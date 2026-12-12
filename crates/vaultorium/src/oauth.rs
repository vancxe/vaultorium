//! Minimal OAuth 2.1 authorization server for ChatGPT custom connectors.
//!
//! The connector only offers OAuth or no authentication. This module implements
//! the discovery documents, Dynamic Client Registration, authorization-code +
//! PKCE, refresh, and opaque access tokens. The static bearer token remains
//! valid for local scripts and the stdio transport.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::{
    Form, Json,
    extract::{ConnectInfo, Query, State},
    http::{
        HeaderMap, HeaderValue, StatusCode,
        header::{AUTHORIZATION, RETRY_AFTER},
    },
    response::{Html, IntoResponse, Redirect, Response},
};
use base64::Engine;
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

use crate::state::AppState;

const ACCESS_TTL_SECS: u64 = 3_600;
const REFRESH_TTL_SECS: u64 = 30 * 24 * 3_600;
const CODE_TTL_SECS: u64 = 300;
const DEFAULT_SCOPE: &str = "mcp";
const MAX_CLIENTS: usize = 64;
const MAX_REDIRECT_URIS: usize = 5;
const MAX_REDIRECT_URI_LEN: usize = 2_048;
const MAX_CLIENT_NAME_LEN: usize = 128;
const CLIENT_IDLE_TTL: Duration = Duration::from_secs(24 * 3_600);
const REGISTRATION_LIMIT: u32 = 20;
const REGISTRATION_WINDOW: Duration = Duration::from_secs(3_600);
const LOGIN_LIMIT: u32 = 20;
const LOGIN_WINDOW: Duration = Duration::from_secs(15 * 60);
const MAX_RATE_ENTRIES: usize = 4_096;
const MAX_PENDING_AUTH: usize = 128;
const MAX_PENDING_PER_CLIENT: usize = 4;
const MAX_STATE_LEN: usize = 512;
const MAX_CHALLENGE_LEN: usize = 128;
const MAX_RESOURCE_LEN: usize = 2_048;
const MAX_CODES: usize = 256;
const MAX_ACCESS_TOKENS: usize = 1_024;
const MAX_REFRESH_TOKENS: usize = 1_024;
const PENDING_AUTH_TTL: Duration = Duration::from_secs(CODE_TTL_SECS);

#[derive(Default)]
pub(crate) struct OAuthStore {
    clients: HashMap<String, Client>,
    codes: HashMap<String, AuthCode>,
    access: HashMap<String, AccessToken>,
    refresh: HashMap<String, RefreshToken>,
    registration_rate: HashMap<IpAddr, RateWindow>,
    login_rate: HashMap<String, RateWindow>,
    pending: HashMap<String, PendingAuth>,
}

struct PendingAuth {
    query: AuthorizeQuery,
    scope: String,
    expires: Instant,
}

struct Client {
    redirect_uris: Vec<String>,
    secret: Option<String>,
    name: Option<String>,
    scope: String,
    last_used: Instant,
}

struct AuthCode {
    client_id: String,
    redirect_uri: String,
    code_challenge: String,
    scope: String,
    expires: Instant,
}

struct AccessToken {
    client_id: String,
    scope: String,
    expires: Instant,
}

struct RefreshToken {
    client_id: String,
    scope: String,
    expires: Instant,
}

#[derive(Clone, Copy)]
struct RateWindow {
    starts: Instant,
    count: u32,
}

impl OAuthStore {
    fn prune(&mut self) {
        let now = Instant::now();
        self.codes.retain(|_, code| code.expires > now);
        self.access.retain(|_, token| token.expires > now);
        self.refresh.retain(|_, token| token.expires > now);
        self.pending.retain(|_, pending| pending.expires > now);
        if self.pending.len() > MAX_PENDING_AUTH {
            self.pending.clear();
        }

        // A client is kept while it has an active grant, or for one day after
        // its last use. This bounds the unauthenticated DCR surface.
        let active_clients: Vec<String> = self
            .access
            .values()
            .map(|token| token.client_id.clone())
            .chain(self.refresh.values().map(|token| token.client_id.clone()))
            .collect();
        self.clients.retain(|id, client| {
            client.last_used + CLIENT_IDLE_TTL > now
                || active_clients.iter().any(|active| active == id)
        });
    }

    /// Drop the least recently used client and everything tied to it when the
    /// table is full, so a finished or abandoned connector cannot block new
    /// registrations for the life of the process.
    fn make_room(&mut self) -> bool {
        if self.clients.len() < MAX_CLIENTS {
            return true;
        }
        let Some(oldest) = self
            .clients
            .iter()
            .min_by_key(|(_, client)| client.last_used)
            .map(|(id, _)| id.clone())
        else {
            return false;
        };
        self.clients.remove(&oldest);
        self.codes.retain(|_, code| code.client_id != oldest);
        self.access.retain(|_, token| token.client_id != oldest);
        self.refresh.retain(|_, token| token.client_id != oldest);
        self.pending
            .retain(|_, pending| pending.query.client_id != oldest);
        true
    }

    fn registration_allowed(&mut self, ip: IpAddr) -> bool {
        rate_allowed(
            &mut self.registration_rate,
            ip,
            REGISTRATION_LIMIT,
            REGISTRATION_WINDOW,
        )
    }

    fn login_allowed(&mut self, key: &str) -> bool {
        rate_allowed(
            &mut self.login_rate,
            key.to_string(),
            LOGIN_LIMIT,
            LOGIN_WINDOW,
        )
    }

    pub(crate) fn access_token_valid(&self, token: &str) -> bool {
        self.access
            .get(token)
            .is_some_and(|entry| !entry.scope.is_empty() && entry.expires > Instant::now())
    }
}

fn rate_allowed<K: Eq + Hash + Clone>(
    rates: &mut HashMap<K, RateWindow>,
    key: K,
    limit: u32,
    window: Duration,
) -> bool {
    let now = Instant::now();
    if rates.len() > MAX_RATE_ENTRIES {
        rates.retain(|_, entry| now.duration_since(entry.starts) < window);
        // Still over the cap: evict the largest bucket instead of denying every
        // caller. A global refusal turns a memory bound into an availability
        // control that any unauthenticated caller can trip.
        while rates.len() > MAX_RATE_ENTRIES {
            let victim = rates
                .iter()
                .max_by_key(|(_, entry)| entry.count)
                .map(|(key, _)| key.clone());
            match victim {
                Some(key) => {
                    rates.remove(&key);
                }
                None => break,
            }
        }
    }
    let entry = rates.entry(key).or_insert(RateWindow {
        starts: now,
        count: 0,
    });
    if now.duration_since(entry.starts) >= window {
        entry.starts = now;
        entry.count = 0;
    }
    if entry.count >= limit {
        false
    } else {
        entry.count += 1;
        true
    }
}

fn client_ip(peer: SocketAddr, headers: &HeaderMap, trust_proxy: bool) -> IpAddr {
    if trust_proxy
        && peer.ip().is_loopback()
        && let Some(value) = headers
            .get("x-forwarded-for")
            .and_then(|value| value.to_str().ok())
            // The trusted hop appends the address it observed, so the last
            // element is the one the proxy wrote. The leftmost element is
            // supplied by the client whenever the proxy appends instead of
            // replacing, which would hand the rate-limit key to the caller.
            .and_then(|value| value.split(',').next_back())
            .and_then(|value| value.trim().parse::<IpAddr>().ok())
    {
        return value;
    }
    peer.ip()
}

pub(crate) fn public_base(state: &AppState) -> String {
    let base = state
        .settings
        .server
        .public_url
        .clone()
        .unwrap_or_else(|| format!("http://{}", state.settings.server.bind));
    base.trim_end_matches('/').to_string()
}

pub(crate) async fn protected_resource_metadata(State(state): State<Arc<AppState>>) -> Json<Value> {
    let base = public_base(&state);
    Json(json!({
        "resource": format!("{base}/mcp"),
        "authorization_servers": [base],
        "bearer_methods_supported": ["header"],
        "scopes_supported": [DEFAULT_SCOPE],
    }))
}

pub(crate) async fn authorization_server_metadata(
    State(state): State<Arc<AppState>>,
) -> Json<Value> {
    let base = public_base(&state);
    Json(json!({
        "issuer": base,
        "authorization_endpoint": format!("{base}/oauth/authorize"),
        "token_endpoint": format!("{base}/oauth/token"),
        "registration_endpoint": format!("{base}/oauth/register"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "token_endpoint_auth_methods_supported": [
            "none",
            "client_secret_post",
            "client_secret_basic"
        ],
        "scopes_supported": [DEFAULT_SCOPE],
        "resource": format!("{base}/mcp"),
    }))
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct AuthorizeQuery {
    response_type: Option<String>,
    client_id: String,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    code_challenge_method: Option<String>,
    scope: Option<String>,
    resource: Option<String>,
}

#[derive(Debug, Deserialize)]
pub(crate) struct AuthorizeForm {
    response_type: Option<String>,
    client_id: String,
    redirect_uri: String,
    state: Option<String>,
    code_challenge: String,
    code_challenge_method: Option<String>,
    scope: Option<String>,
    resource: Option<String>,
    nonce: String,
    password: String,
}

async fn validate_authorize(state: &AppState, query: &AuthorizeQuery) -> Result<String, String> {
    if query.response_type.as_deref().unwrap_or("code") != "code" {
        return Err("response_type must be code".into());
    }
    if query.code_challenge_method.as_deref().unwrap_or("S256") != "S256" {
        return Err("only S256 PKCE is supported".into());
    }
    if query.code_challenge.is_empty() || query.code_challenge.len() > MAX_CHALLENGE_LEN {
        return Err("code_challenge must be between 1 and 128 characters".into());
    }
    if query.client_id.len() > 256 {
        return Err("client_id is too long".into());
    }
    if query.redirect_uri.len() > MAX_REDIRECT_URI_LEN {
        return Err("redirect_uri is too long".into());
    }
    if query
        .state
        .as_ref()
        .is_some_and(|value| value.len() > MAX_STATE_LEN)
    {
        return Err("state is too long".into());
    }
    if query
        .resource
        .as_ref()
        .is_some_and(|value| value.len() > MAX_RESOURCE_LEN)
    {
        return Err("resource is too long".into());
    }
    let mut store = state.oauth.lock().await;
    store.prune();
    let client = store
        .clients
        .get_mut(&query.client_id)
        .ok_or_else(|| "unknown client_id".to_string())?;
    if !client
        .redirect_uris
        .iter()
        .any(|uri| uri == &query.redirect_uri)
    {
        return Err("redirect_uri is not registered for this client".into());
    }
    let scope = canonical_scope(query.scope.as_deref(), &client.scope)?;
    Ok(scope)
}

pub(crate) async fn authorize_get(
    State(state): State<Arc<AppState>>,
    Query(query): Query<AuthorizeQuery>,
) -> Response {
    let scope = match validate_authorize(&state, &query).await {
        Ok(scope) => scope,
        Err(error) => return html_error(StatusCode::BAD_REQUEST, &error),
    };
    let nonce = match random_token() {
        Ok(nonce) => nonce,
        Err(()) => return html_error(StatusCode::INTERNAL_SERVER_ERROR, "Entropy failure"),
    };
    let client_name = {
        let mut store = state.oauth.lock().await;
        store.prune();
        if store.pending.len() >= MAX_PENDING_AUTH
            || store
                .pending
                .values()
                .filter(|pending| pending.query.client_id == query.client_id)
                .count()
                >= MAX_PENDING_PER_CLIENT
        {
            return html_error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many pending authorization requests. Try again shortly.",
            );
        }
        store.pending.insert(
            nonce.clone(),
            PendingAuth {
                query: query.clone(),
                scope: scope.clone(),
                expires: Instant::now() + PENDING_AUTH_TTL,
            },
        );
        store
            .clients
            .get(&query.client_id)
            .and_then(|client| client.name.clone())
            .unwrap_or_else(|| query.client_id.clone())
    };
    Html(render_form(&query, &scope, &client_name, &nonce)).into_response()
}

pub(crate) async fn authorize_post(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Form(form): Form<AuthorizeForm>,
) -> Response {
    // Rate-limit the password attempt by client address, not by the
    // attacker-supplied client_id: registration is open, so a per-client key
    // lets one address try a fresh bucket for every registered client.
    let client_key =
        client_ip(peer, &headers, state.settings.server.trust_proxy_headers).to_string();
    {
        let mut store = state.oauth.lock().await;
        store.prune();
        if !store.login_allowed(&client_key) {
            return html_error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many authorization attempts. Wait a few minutes and try again.",
            );
        }
    }

    let query = AuthorizeQuery {
        response_type: form.response_type.clone(),
        client_id: form.client_id.clone(),
        redirect_uri: form.redirect_uri.clone(),
        state: form.state.clone(),
        code_challenge: form.code_challenge.clone(),
        code_challenge_method: form.code_challenge_method.clone(),
        scope: form.scope.clone(),
        resource: form.resource.clone(),
    };
    let pending = {
        let mut store = state.oauth.lock().await;
        store.prune();
        store.pending.remove(&form.nonce)
    };
    let Some(pending) = pending else {
        return html_error(
            StatusCode::BAD_REQUEST,
            "The authorization request is missing or expired. Start again from the client.",
        );
    };
    if pending.expires <= Instant::now() || !same_authorization_request(&pending.query, &query) {
        return html_error(
            StatusCode::BAD_REQUEST,
            "The authorization request changed or expired. Start again from the client.",
        );
    }
    let scope = match validate_authorize(&state, &query).await {
        Ok(scope) => scope,
        Err(error) => return html_error(StatusCode::BAD_REQUEST, &error),
    };
    if scope != pending.scope {
        return html_error(
            StatusCode::BAD_REQUEST,
            "The authorization scope changed. Start again from the client.",
        );
    }

    let Some(expected) = oauth_password(&state) else {
        return html_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "No OAuth password or bearer token is configured",
        );
    };
    if expected.trim().len() < 32 {
        return html_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "The OAuth password must be at least 32 characters",
        );
    }
    if !constant_eq(form.password.trim().as_bytes(), expected.trim().as_bytes()) {
        return html_error(
            StatusCode::UNAUTHORIZED,
            "Invalid token. Use the Vaultorium bearer token.",
        );
    }

    let Ok(code) = random_token() else {
        return html_error(StatusCode::INTERNAL_SERVER_ERROR, "Entropy failure");
    };
    {
        let mut store = state.oauth.lock().await;
        if store.codes.len() >= MAX_CODES {
            return html_error(
                StatusCode::TOO_MANY_REQUESTS,
                "Too many pending authorization codes. Try again shortly.",
            );
        }
        store.codes.insert(
            code.clone(),
            AuthCode {
                client_id: form.client_id.clone(),
                redirect_uri: form.redirect_uri.clone(),
                code_challenge: form.code_challenge.clone(),
                scope,
                expires: Instant::now() + Duration::from_secs(CODE_TTL_SECS),
            },
        );
    }

    let mut serializer = form_urlencoded::Serializer::new(String::new());
    serializer.append_pair("code", &code);
    if let Some(state_value) = &form.state {
        serializer.append_pair("state", state_value);
    }
    let separator = if form.redirect_uri.contains('?') {
        '&'
    } else {
        '?'
    };
    let location = format!("{}{separator}{}", form.redirect_uri, serializer.finish());
    Redirect::to(&location).into_response()
}

#[derive(Debug, Deserialize)]
pub(crate) struct TokenForm {
    grant_type: String,
    code: Option<String>,
    redirect_uri: Option<String>,
    client_id: Option<String>,
    client_secret: Option<String>,
    code_verifier: Option<String>,
    refresh_token: Option<String>,
    scope: Option<String>,
}

pub(crate) async fn token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    let basic = basic_credentials(&headers);
    let client_id = form
        .client_id
        .clone()
        .or_else(|| basic.as_ref().map(|(id, _)| id.clone()))
        .unwrap_or_default();
    if client_id.is_empty() {
        return oauth_error("invalid_client", "client_id is required");
    }
    let client_secret = form
        .client_secret
        .clone()
        .or_else(|| basic.map(|(_, secret)| secret));

    let mut store = state.oauth.lock().await;
    store.prune();
    let Some(client) = store.clients.get(&client_id) else {
        return oauth_error("invalid_client", "unknown client_id");
    };
    if let Some(expected) = &client.secret {
        let provided = client_secret.as_deref().unwrap_or("");
        if !constant_eq(provided.as_bytes(), expected.as_bytes()) {
            return oauth_error("invalid_client", "invalid client secret");
        }
    }

    match form.grant_type.as_str() {
        "authorization_code" => {
            let Some(code_value) = form.code.clone() else {
                return oauth_error("invalid_request", "code is required");
            };
            let Some(code) = store.codes.remove(&code_value) else {
                return oauth_error("invalid_grant", "authorization code is invalid or used");
            };
            if code.expires <= Instant::now() {
                return oauth_error("invalid_grant", "authorization code expired");
            }
            if code.client_id != client_id
                || code.redirect_uri != form.redirect_uri.clone().unwrap_or_default()
            {
                return oauth_error("invalid_grant", "authorization code does not match client");
            }
            let verifier = form.code_verifier.as_deref().unwrap_or("");
            if !verify_pkce(verifier, &code.code_challenge) {
                return oauth_error("invalid_grant", "PKCE verification failed");
            }
            if store.access.len() >= MAX_ACCESS_TOKENS || store.refresh.len() >= MAX_REFRESH_TOKENS
            {
                return oauth_error("temporarily_unavailable", "token store is full");
            }

            let Ok(access) = random_token() else {
                return oauth_error("server_error", "entropy failure");
            };
            let Ok(refresh) = random_token() else {
                return oauth_error("server_error", "entropy failure");
            };
            let now = Instant::now();
            let scope = code.scope;
            store.access.insert(
                access.clone(),
                AccessToken {
                    client_id: client_id.clone(),
                    scope: scope.clone(),
                    expires: now + Duration::from_secs(ACCESS_TTL_SECS),
                },
            );
            store.refresh.insert(
                refresh.clone(),
                RefreshToken {
                    client_id: client_id.clone(),
                    scope: scope.clone(),
                    expires: now + Duration::from_secs(REFRESH_TTL_SECS),
                },
            );
            if let Some(client) = store.clients.get_mut(&client_id) {
                client.last_used = now;
            }
            Json(json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": ACCESS_TTL_SECS,
                "refresh_token": refresh,
                "scope": scope,
            }))
            .into_response()
        }
        "refresh_token" => {
            let Some(token_value) = form.refresh_token.clone() else {
                return oauth_error("invalid_request", "refresh_token is required");
            };
            let Some(refresh) = store.refresh.remove(&token_value) else {
                return oauth_error("invalid_grant", "refresh token is invalid or used");
            };
            if refresh.expires <= Instant::now() || refresh.client_id != client_id {
                return oauth_error("invalid_grant", "refresh token expired or mismatched");
            }
            let scope = match canonical_scope(form.scope.as_deref(), &refresh.scope) {
                Ok(scope) => scope,
                Err(error) => return oauth_error("invalid_scope", &error),
            };
            if store.access.len() >= MAX_ACCESS_TOKENS || store.refresh.len() >= MAX_REFRESH_TOKENS
            {
                return oauth_error("temporarily_unavailable", "token store is full");
            }
            let Ok(access) = random_token() else {
                return oauth_error("server_error", "entropy failure");
            };
            let Ok(new_refresh) = random_token() else {
                return oauth_error("server_error", "entropy failure");
            };
            let now = Instant::now();
            store.access.insert(
                access.clone(),
                AccessToken {
                    client_id: client_id.clone(),
                    scope: scope.clone(),
                    expires: now + Duration::from_secs(ACCESS_TTL_SECS),
                },
            );
            store.refresh.insert(
                new_refresh.clone(),
                RefreshToken {
                    client_id,
                    scope: scope.clone(),
                    expires: now + Duration::from_secs(REFRESH_TTL_SECS),
                },
            );
            Json(json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": ACCESS_TTL_SECS,
                "refresh_token": new_refresh,
                "scope": scope,
            }))
            .into_response()
        }
        _ => oauth_error(
            "unsupported_grant_type",
            "only authorization_code and refresh_token are supported",
        ),
    }
}

#[derive(Debug, Deserialize)]
pub(crate) struct RegisterRequest {
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    client_name: Option<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
    scope: Option<String>,
}

pub(crate) async fn register(
    State(state): State<Arc<AppState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(request): Json<RegisterRequest>,
) -> Response {
    let ip = client_ip(peer, &headers, state.settings.server.trust_proxy_headers);
    {
        let mut store = state.oauth.lock().await;
        store.prune();
        if !store.registration_allowed(ip) {
            return oauth_rate_limited("client registration rate limit exceeded");
        }
        if !store.make_room() {
            return oauth_rate_limited("client registration limit reached");
        }
    }

    let redirect_uris = match validate_redirect_uris(&request.redirect_uris) {
        Ok(uris) => uris,
        Err(error) => return oauth_error("invalid_redirect_uri", &error),
    };
    let method = request
        .token_endpoint_auth_method
        .as_deref()
        .unwrap_or("none");
    if !matches!(
        method,
        "none" | "client_secret_post" | "client_secret_basic"
    ) {
        return oauth_error(
            "invalid_client_metadata",
            "unsupported token_endpoint_auth_method",
        );
    }
    let grant_types = match normalize_grant_types(request.grant_types.as_deref()) {
        Ok(grants) => grants,
        Err(error) => return oauth_error("invalid_client_metadata", &error),
    };
    let response_types = match normalize_response_types(request.response_types.as_deref()) {
        Ok(types) => types,
        Err(error) => return oauth_error("invalid_client_metadata", &error),
    };
    let scope = match canonical_scope(request.scope.as_deref(), DEFAULT_SCOPE) {
        Ok(scope) => scope,
        Err(error) => return oauth_error("invalid_scope", &error),
    };
    let name = request
        .client_name
        .as_deref()
        .map(str::trim)
        .filter(|name| !name.is_empty());
    if name.is_some_and(|name| name.len() > MAX_CLIENT_NAME_LEN) {
        return oauth_error("invalid_client_metadata", "client_name is too long");
    }

    let Ok(client_id) = random_token() else {
        return oauth_error("server_error", "entropy failure");
    };
    let secret = if method == "none" {
        None
    } else {
        match random_token() {
            Ok(value) => Some(value),
            Err(()) => return oauth_error("server_error", "entropy failure"),
        }
    };
    let issued_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    {
        let mut store = state.oauth.lock().await;
        store.prune();
        if !store.make_room() {
            return oauth_rate_limited("client registration limit reached");
        }
        store.clients.insert(
            client_id.clone(),
            Client {
                redirect_uris: redirect_uris.clone(),
                secret: secret.clone(),
                name: name.map(str::to_string),
                scope: scope.clone(),
                last_used: Instant::now(),
            },
        );
    }

    let response = json!({
        "client_id": client_id,
        "client_id_issued_at": issued_at,
        "client_secret": secret,
        "token_endpoint_auth_method": method,
        "redirect_uris": redirect_uris,
        "grant_types": grant_types,
        "response_types": response_types,
        "scope": scope,
    });
    Json(response).into_response()
}

fn same_authorization_request(left: &AuthorizeQuery, right: &AuthorizeQuery) -> bool {
    // response_type, PKCE method, and scope are normalized by the form. The
    // values that must not change are the client, redirect, state, PKCE
    // challenge, and resource.
    left.client_id == right.client_id
        && left.redirect_uri == right.redirect_uri
        && left.state == right.state
        && left.code_challenge == right.code_challenge
        && left.resource == right.resource
}

fn validate_redirect_uris(uris: &[String]) -> Result<Vec<String>, String> {
    if uris.is_empty() {
        return Err("at least one redirect_uri is required".into());
    }
    if uris.len() > MAX_REDIRECT_URIS {
        return Err(format!(
            "at most {MAX_REDIRECT_URIS} redirect_uris are allowed"
        ));
    }
    let mut validated = Vec::with_capacity(uris.len());
    for uri in uris {
        if uri.len() > MAX_REDIRECT_URI_LEN {
            return Err("redirect_uri is too long".into());
        }
        if uri.trim() != uri || uri.bytes().any(|byte| byte.is_ascii_control()) {
            return Err("redirect_uri contains whitespace or control characters".into());
        }
        if uri.contains('#') {
            return Err("redirect_uri must not contain a fragment".into());
        }
        let parsed: axum::http::Uri = uri
            .parse()
            .map_err(|_| "redirect_uri must be an absolute URL".to_string())?;
        let scheme = parsed.scheme_str().unwrap_or("");
        if !scheme.eq_ignore_ascii_case("https") && !scheme.eq_ignore_ascii_case("http") {
            return Err("redirect_uri must use http or https".into());
        }
        let Some(authority) = parsed.authority() else {
            return Err("redirect_uri must include a host".into());
        };
        if authority.as_str().contains('@') {
            return Err("redirect_uri must not contain user information".into());
        }
        if scheme.eq_ignore_ascii_case("http") && !is_loopback_host(authority.host()) {
            return Err("http redirect_uris are only allowed for localhost".into());
        }
        if !validated.contains(uri) {
            validated.push(uri.clone());
        }
    }
    Ok(validated)
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "::1" | "[::1]")
}

fn normalize_grant_types(grants: Option<&[String]>) -> Result<Vec<String>, String> {
    let grants = grants
        .map(|values| values.to_vec())
        .unwrap_or_else(|| vec!["authorization_code".into(), "refresh_token".into()]);
    if grants.is_empty() {
        return Err("grant_types must not be empty".into());
    }
    for grant in &grants {
        if !matches!(grant.as_str(), "authorization_code" | "refresh_token") {
            return Err(format!("unsupported grant_type: {grant}"));
        }
    }
    if !grants.iter().any(|grant| grant == "authorization_code") {
        return Err("authorization_code must be an allowed grant type".into());
    }
    Ok(grants)
}

fn normalize_response_types(types: Option<&[String]>) -> Result<Vec<String>, String> {
    let types = types
        .map(|values| values.to_vec())
        .unwrap_or_else(|| vec!["code".into()]);
    if types.is_empty() || types.iter().any(|value| value != "code") {
        return Err("response_types must be [\"code\"]".into());
    }
    Ok(types)
}

fn render_form(query: &AuthorizeQuery, scope: &str, client_name: &str, nonce: &str) -> String {
    let mut hidden = String::new();
    let fields = [
        ("response_type", "code"),
        ("client_id", query.client_id.as_str()),
        ("redirect_uri", query.redirect_uri.as_str()),
        ("code_challenge", query.code_challenge.as_str()),
        ("code_challenge_method", "S256"),
        ("scope", scope),
        ("nonce", nonce),
    ];
    for (name, value) in fields {
        hidden.push_str(&format!(
            "<input type=\"hidden\" name=\"{}\" value=\"{}\">",
            escape_html(name),
            escape_html(value)
        ));
    }
    if let Some(state) = &query.state {
        hidden.push_str(&format!(
            "<input type=\"hidden\" name=\"state\" value=\"{}\">",
            escape_html(state)
        ));
    }
    if let Some(resource) = &query.resource {
        hidden.push_str(&format!(
            "<input type=\"hidden\" name=\"resource\" value=\"{}\">",
            escape_html(resource)
        ));
    }

    format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Vaultorium authorization</title>
<style>
  :root {{ color-scheme: dark; }}
  body {{ margin: 0; font: 16px/1.5 ui-sans-serif, system-ui, sans-serif; background: #0b1220; color: #f8fafc; }}
  main {{ max-width: 34rem; margin: 8vh auto; padding: 2rem; background: #111b2e; border: 1px solid #26344d; border-radius: 1rem; }}
  h1 {{ margin: 0 0 .5rem; font-size: 1.4rem; }}
  p {{ color: #cbd5e1; }}
  label {{ display: block; margin: 1.25rem 0 .4rem; color: #e2e8f0; }}
  input[type=password] {{ width: 100%; box-sizing: border-box; padding: .75rem; border-radius: .5rem; border: 1px solid #334155; background: #0b1220; color: #f8fafc; }}
  button {{ margin-top: 1rem; width: 100%; padding: .8rem; border: 0; border-radius: .5rem; background: #14b8a6; color: #062a27; font-weight: 700; cursor: pointer; }}
  small {{ color: #94a3b8; }}
</style>
</head>
<body>
<main>
  <h1>Vaultorium</h1>
  <p><strong>{client}</strong> wants to connect to your Obsidian memory.</p>
  <p>The client will return the authorization code to <code>{redirect}</code>.</p>
  <p>Only continue if you started this connection from your own client. Check the redirect host before entering a secret.</p>
  <form method="post" action="/oauth/authorize">
    {hidden}
    <label for="password">Vaultorium bearer token</label>
    <input id="password" name="password" type="password" autocomplete="current-password" required autofocus>
    <small>Paste the bearer token from your Vaultorium token file. It is used once to issue an OAuth access token.</small>
    <button type="submit">Authorize</button>
  </form>
</main>
</body>
</html>"#,
        client = escape_html(client_name),
        redirect = escape_html(&query.redirect_uri),
        hidden = hidden
    )
}

fn html_error(status: StatusCode, message: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>Vaultorium authorization</title><body style=\"font:16px system-ui;background:#0b1220;color:#f8fafc;padding:3rem\"><h1>Authorization failed</h1><p>{}</p></body>",
        escape_html(message)
    );
    (status, Html(body)).into_response()
}

fn oauth_error(error: &str, description: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": error, "error_description": description })),
    )
        .into_response()
}

fn oauth_rate_limited(description: &str) -> Response {
    let mut response = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "error": "temporarily_unavailable",
            "error_description": description,
        })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("60"));
    response
}

fn canonical_scope(requested: Option<&str>, allowed: &str) -> Result<String, String> {
    let value = requested
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(allowed);
    let mut scopes = Vec::new();
    for scope in value.split_whitespace() {
        if scope != DEFAULT_SCOPE {
            return Err(format!("unsupported scope: {scope}"));
        }
        if !allowed
            .split_whitespace()
            .any(|candidate| candidate == scope)
        {
            return Err(format!("scope is not allowed for this client: {scope}"));
        }
        if !scopes.contains(&scope) {
            scopes.push(scope);
        }
    }
    if scopes.is_empty() {
        return Err("scope must not be empty".into());
    }
    Ok(scopes.join(" "))
}

fn oauth_password(state: &AppState) -> Option<String> {
    std::env::var("VAULTORIUM_OAUTH_PASSWORD")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| state.token.as_deref().map(str::to_string))
}

fn basic_credentials(headers: &HeaderMap) -> Option<(String, String)> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let encoded = value.strip_prefix("Basic ")?;
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let text = String::from_utf8(decoded).ok()?;
    let (client_id, secret) = text.split_once(':')?;
    Some((client_id.to_string(), secret.to_string()))
}

fn verify_pkce(verifier: &str, challenge: &str) -> bool {
    if verifier.len() < 43 || verifier.len() > 128 {
        return false;
    }
    let digest = Sha256::digest(verifier.as_bytes());
    let expected = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    expected.as_bytes().ct_eq(challenge.as_bytes()).into()
}

fn random_token() -> Result<String, ()> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|_| ())?;
    Ok(base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes))
}

fn constant_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    left.ct_eq(right).into()
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_cap_never_denies_a_fresh_key_globally() {
        let mut rates: HashMap<IpAddr, RateWindow> = HashMap::new();
        let window = Duration::from_secs(900);
        for index in 0..MAX_RATE_ENTRIES + 64 {
            let ip: IpAddr = IpAddr::from(std::net::Ipv6Addr::from(index as u128 + 1));
            assert!(rate_allowed(&mut rates, ip, 20, window));
        }
        // The map is bounded, and a caller with its own budget is still served.
        assert!(rates.len() <= MAX_RATE_ENTRIES + 1);
        let fresh: IpAddr = "203.0.113.7".parse().unwrap();
        assert!(rate_allowed(&mut rates, fresh, 20, window));
    }

    #[test]
    fn forwarded_for_uses_the_element_the_proxy_appended() {
        let peer: SocketAddr = "127.0.0.1:1234".parse().unwrap();
        let mut headers = HeaderMap::new();
        headers.insert(
            "x-forwarded-for",
            "198.51.100.9, 203.0.113.5".parse().unwrap(),
        );
        assert_eq!(
            client_ip(peer, &headers, true),
            "203.0.113.5".parse::<IpAddr>().unwrap(),
            "the appended hop is trusted, not the client-supplied prefix"
        );
        assert_eq!(client_ip(peer, &headers, false), peer.ip());
    }

    #[test]
    fn expired_access_tokens_are_rejected() {
        let mut store = OAuthStore::default();
        store.access.insert(
            "expired".into(),
            AccessToken {
                client_id: "client".into(),
                scope: DEFAULT_SCOPE.into(),
                expires: Instant::now() - Duration::from_secs(1),
            },
        );
        store.access.insert(
            "valid".into(),
            AccessToken {
                client_id: "client".into(),
                scope: DEFAULT_SCOPE.into(),
                expires: Instant::now() + Duration::from_secs(60),
            },
        );
        assert!(!store.access_token_valid("expired"));
        assert!(store.access_token_valid("valid"));
        assert!(!store.access_token_valid("missing"));
    }

    #[test]
    fn pkce_s256_rejects_wrong_and_short_verifiers() {
        let verifier = "a".repeat(43);
        let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(Sha256::digest(verifier.as_bytes()));
        assert!(verify_pkce(&verifier, &challenge));
        assert!(!verify_pkce(&"b".repeat(43), &challenge));
        assert!(!verify_pkce("too-short", &challenge));
    }

    #[test]
    fn scopes_cannot_exceed_the_client_grant() {
        assert_eq!(canonical_scope(None, DEFAULT_SCOPE).unwrap(), "mcp");
        assert_eq!(
            canonical_scope(Some(" mcp "), DEFAULT_SCOPE).unwrap(),
            "mcp"
        );
        assert!(canonical_scope(Some("mcp admin"), DEFAULT_SCOPE).is_err());
        assert!(canonical_scope(Some("admin"), DEFAULT_SCOPE).is_err());
        assert!(canonical_scope(Some(""), "").is_err());
    }

    #[test]
    fn dynamic_registration_validates_redirect_uris() {
        assert!(validate_redirect_uris(&["https://example.com/callback".into()]).is_ok());
        assert!(validate_redirect_uris(&["http://127.0.0.1:9999/callback".into()]).is_ok());
        assert!(validate_redirect_uris(&["http://localhost/callback".into()]).is_ok());
        assert!(validate_redirect_uris(&["http://example.com/callback".into()]).is_err());
        assert!(validate_redirect_uris(&["https://example.com/callback#frag".into()]).is_err());
        assert!(validate_redirect_uris(&["not-a-url".into()]).is_err());
        let too_many = (0..=MAX_REDIRECT_URIS)
            .map(|index| format!("https://example.com/{index}"))
            .collect::<Vec<_>>();
        assert!(validate_redirect_uris(&too_many).is_err());
    }

    #[test]
    fn registration_metadata_is_restricted() {
        assert_eq!(
            normalize_grant_types(None).unwrap(),
            vec!["authorization_code", "refresh_token"]
        );
        assert!(normalize_grant_types(Some(&["refresh_token".into()])).is_err());
        assert!(normalize_grant_types(Some(&["implicit".into()])).is_err());
        assert_eq!(normalize_response_types(None).unwrap(), vec!["code"]);
        assert!(normalize_response_types(Some(&["token".into()])).is_err());
    }

    #[test]
    fn authorization_request_binding_rejects_mutated_fields() {
        let base = AuthorizeQuery {
            response_type: None,
            client_id: "client".into(),
            redirect_uri: "https://example.com/callback".into(),
            state: Some("state".into()),
            code_challenge: "challenge".into(),
            code_challenge_method: None,
            scope: None,
            resource: None,
        };
        let mut changed = base.clone();
        changed.redirect_uri = "https://evil.example/callback".into();
        assert!(!same_authorization_request(&base, &changed));
        changed = base.clone();
        changed.state = Some("other".into());
        assert!(!same_authorization_request(&base, &changed));
        assert!(same_authorization_request(&base, &base.clone()));
    }

    #[test]
    fn rate_limiter_blocks_after_limit() {
        let ip = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);
        let mut rates = HashMap::new();
        assert!(rate_allowed(&mut rates, ip, 2, Duration::from_secs(60)));
        assert!(rate_allowed(&mut rates, ip, 2, Duration::from_secs(60)));
        assert!(!rate_allowed(&mut rates, ip, 2, Duration::from_secs(60)));
    }

    #[test]
    fn prune_drops_expired_grants_and_idle_clients() {
        let now = Instant::now();
        let mut store = OAuthStore::default();
        store.clients.insert(
            "idle".into(),
            Client {
                redirect_uris: vec![],
                secret: None,
                name: None,
                scope: DEFAULT_SCOPE.into(),
                last_used: now - Duration::from_secs(2 * 24 * 3_600),
            },
        );
        store.clients.insert(
            "active".into(),
            Client {
                redirect_uris: vec![],
                secret: None,
                name: None,
                scope: DEFAULT_SCOPE.into(),
                last_used: now - Duration::from_secs(2 * 24 * 3_600),
            },
        );
        store.codes.insert(
            "expired-code".into(),
            AuthCode {
                client_id: "active".into(),
                redirect_uri: "https://example.com/callback".into(),
                code_challenge: "challenge".into(),
                scope: DEFAULT_SCOPE.into(),
                expires: now - Duration::from_secs(1),
            },
        );
        store.access.insert(
            "active-token".into(),
            AccessToken {
                client_id: "active".into(),
                scope: DEFAULT_SCOPE.into(),
                expires: now + Duration::from_secs(60),
            },
        );
        store.prune();
        assert!(!store.clients.contains_key("idle"));
        assert!(store.clients.contains_key("active"));
        assert!(store.codes.is_empty());
        assert_eq!(store.access.len(), 1);
    }
}
