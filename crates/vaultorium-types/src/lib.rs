//! Shared configuration and MCP tool contract.
//!
//! Both the thin `vaultorium` MCP router and the heavy `vaultorium-core`
//! worker depend on this crate. The router owns the tool schemas; the worker
//! owns the filesystem and search implementation. Keeping the argument types
//! in one place prevents the two halves of the contract drifting apart.

use std::collections::{BTreeMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default bind address. The public surface is a tunnel in front of this.
pub const DEFAULT_BIND: &str = "127.0.0.1:8787";
/// Worker responses up to one maximum-size note plus JSON framing. A smaller
/// value makes the documented 8 MiB note limit unreachable.
pub const DEFAULT_MAX_OUTPUT_BYTES: usize = 9 * 1024 * 1024;

/// Tool names. Used by the router and the worker.
pub mod ops {
    pub const LIST_VAULTS: &str = "list_vaults";
    pub const GET_VAULT_INFO: &str = "get_vault_info";
    pub const LIST_NOTES: &str = "list_notes";
    pub const LIST_FOLDERS: &str = "list_folders";
    pub const CREATE_FOLDER: &str = "create_folder";
    pub const READ_NOTE: &str = "read_note";
    pub const CREATE_NOTE: &str = "create_note";
    pub const UPDATE_NOTE: &str = "update_note";
    pub const APPEND_NOTE: &str = "append_note";
    pub const DELETE_NOTE: &str = "delete_note";
    pub const MOVE_NOTE: &str = "move_note";
    pub const SEARCH_NOTES: &str = "search_notes";
    pub const SEMANTIC_SEARCH: &str = "semantic_search";
    pub const GET_LINKS: &str = "get_links";
    pub const GET_BACKLINKS: &str = "get_backlinks";
    pub const GET_GRAPH: &str = "get_graph";
    pub const LIST_TAGS: &str = "list_tags";
    pub const NOTES_BY_TAG: &str = "notes_by_tag";
    pub const GET_FRONTMATTER: &str = "get_frontmatter";
    pub const SET_FRONTMATTER: &str = "set_frontmatter";
    pub const GET_DAILY_NOTE: &str = "get_daily_note";
    pub const APPEND_DAILY_NOTE: &str = "append_daily_note";
    pub const LIST_ATTACHMENTS: &str = "list_attachments";
    pub const READ_ATTACHMENT: &str = "read_attachment";
    pub const OPEN_NOTE: &str = "open_note";
    pub const REINDEX: &str = "reindex";
    pub const LIST_RECENT_NOTES: &str = "list_recent_notes";
    pub const GET_OUTLINE: &str = "get_outline";
    pub const LIST_TASKS: &str = "list_tasks";
    pub const SET_TASK_STATUS: &str = "set_task_status";
    pub const LIST_UNRESOLVED_LINKS: &str = "list_unresolved_links";
    pub const LIST_TRASH: &str = "list_trash";
    pub const RESTORE_TRASH: &str = "restore_trash";
    pub const LIST_PROPERTIES: &str = "list_properties";
    pub const LIST_ORPHAN_NOTES: &str = "list_orphan_notes";
    pub const WRITE_ATTACHMENT: &str = "write_attachment";
    pub const DELETE_ATTACHMENT: &str = "delete_attachment";

    pub const MEMORY_SEARCH: &str = "memory_search";
    pub const MEMORY_RECALL: &str = "memory_recall";
    pub const MEMORY_RETAIN: &str = "memory_retain";
    pub const MEMORY_CORRECT: &str = "memory_correct";
    pub const MEMORY_FORGET: &str = "memory_forget";
    pub const MEMORY_EVOLUTION: &str = "memory_evolution";
    pub const MEMORY_TIMELINE: &str = "memory_timeline";
    pub const MEMORY_ENTITY: &str = "memory_entity";
    pub const MEMORY_RELATIONS: &str = "memory_relations";
    pub const MEMORY_EVIDENCE: &str = "memory_evidence";
    pub const MEMORY_CONTRADICTIONS: &str = "memory_contradictions";
    pub const MEMORY_CONSOLIDATE: &str = "memory_consolidate";
    pub const MEMORY_CONTEXT: &str = "memory_context";
    pub const MEMORY_STATUS: &str = "memory_status";
    pub const MEMORY_REBUILD: &str = "memory_rebuild";
    pub const MEMORY_EXPLAIN: &str = "memory_explain";
    pub const MEMORY_INSPECT: &str = "memory_inspect";
    pub const MEMORY_COMPARE: &str = "memory_compare";
    pub const MEMORY_VALIDATE: &str = "memory_validate";
    pub const MEMORY_BATCH_RETAIN: &str = "memory_batch_retain";
    pub const MEMORY_GRAPH_NEIGHBORS: &str = "memory_graph_neighbors";
    pub const MEMORY_GRAPH_PATH: &str = "memory_graph_path";
    pub const MEMORY_GRAPH_EXPLORE: &str = "memory_graph_explore";
    pub const MEMORY_IMPACT: &str = "memory_impact";
    pub const MEMORY_VERIFY_EVIDENCE: &str = "memory_verify_evidence";
    pub const MEMORY_TRACE: &str = "memory_trace";
    pub const MEMORY_SOURCE_INSPECT: &str = "memory_source_inspect";
    pub const MEMORY_SOURCE_INGEST: &str = "memory_source_ingest";
    pub const MEMORY_CONTEXT_PLAN: &str = "memory_context_plan";
    pub const MEMORY_CONTEXT_EXPAND: &str = "memory_context_expand";
    pub const MEMORY_CONTEXT_CONTINUE: &str = "memory_context_continue";
    pub const MEMORY_CONTEXT_COMPARE: &str = "memory_context_compare";
    pub const MEMORY_SESSION_OPEN: &str = "memory_session_open";
    pub const MEMORY_CHECKPOINT: &str = "memory_checkpoint";
    pub const MEMORY_SESSION_RESUME: &str = "memory_session_resume";
    pub const MEMORY_SESSION_CLOSE: &str = "memory_session_close";
    pub const MEMORY_INTEGRITY_CHECK: &str = "memory_integrity_check";
    pub const MEMORY_DIAGNOSTICS: &str = "memory_diagnostics";
    pub const MEMORY_MAINTENANCE: &str = "memory_maintenance";
    pub const MEMORY_SNAPSHOT_EXPORT: &str = "memory_snapshot_export";
    pub const MEMORY_SNAPSHOT_IMPORT: &str = "memory_snapshot_import";
    pub const MEMORY_SCOPES: &str = "memory_scopes";
    pub const MEMORY_RETENTION: &str = "memory_retention";
}

/// The MCP tool surface in documentation order. Every entry refers to a name in
/// [`ops`], so the names live in exactly one place; this array only fixes the
/// order and makes the surface enumerable at runtime (`vaultorium tools`).
pub const TOOLS: &[&str] = &[
    ops::LIST_VAULTS,
    ops::GET_VAULT_INFO,
    ops::LIST_NOTES,
    ops::LIST_FOLDERS,
    ops::CREATE_FOLDER,
    ops::READ_NOTE,
    ops::CREATE_NOTE,
    ops::UPDATE_NOTE,
    ops::APPEND_NOTE,
    ops::DELETE_NOTE,
    ops::MOVE_NOTE,
    ops::SEARCH_NOTES,
    ops::SEMANTIC_SEARCH,
    ops::GET_LINKS,
    ops::GET_BACKLINKS,
    ops::GET_GRAPH,
    ops::LIST_TAGS,
    ops::NOTES_BY_TAG,
    ops::GET_FRONTMATTER,
    ops::SET_FRONTMATTER,
    ops::GET_DAILY_NOTE,
    ops::APPEND_DAILY_NOTE,
    ops::LIST_ATTACHMENTS,
    ops::READ_ATTACHMENT,
    ops::OPEN_NOTE,
    ops::REINDEX,
    ops::LIST_RECENT_NOTES,
    ops::GET_OUTLINE,
    ops::LIST_TASKS,
    ops::SET_TASK_STATUS,
    ops::LIST_UNRESOLVED_LINKS,
    ops::LIST_TRASH,
    ops::RESTORE_TRASH,
    ops::LIST_PROPERTIES,
    ops::LIST_ORPHAN_NOTES,
    ops::WRITE_ATTACHMENT,
    ops::DELETE_ATTACHMENT,
    ops::MEMORY_SEARCH,
    ops::MEMORY_RECALL,
    ops::MEMORY_RETAIN,
    ops::MEMORY_CORRECT,
    ops::MEMORY_FORGET,
    ops::MEMORY_EVOLUTION,
    ops::MEMORY_TIMELINE,
    ops::MEMORY_ENTITY,
    ops::MEMORY_RELATIONS,
    ops::MEMORY_EVIDENCE,
    ops::MEMORY_CONTRADICTIONS,
    ops::MEMORY_CONSOLIDATE,
    ops::MEMORY_CONTEXT,
    ops::MEMORY_STATUS,
    ops::MEMORY_REBUILD,
    ops::MEMORY_EXPLAIN,
    ops::MEMORY_INSPECT,
    ops::MEMORY_COMPARE,
    ops::MEMORY_VALIDATE,
    ops::MEMORY_BATCH_RETAIN,
    ops::MEMORY_GRAPH_NEIGHBORS,
    ops::MEMORY_GRAPH_PATH,
    ops::MEMORY_GRAPH_EXPLORE,
    ops::MEMORY_IMPACT,
    ops::MEMORY_VERIFY_EVIDENCE,
    ops::MEMORY_TRACE,
    ops::MEMORY_SOURCE_INSPECT,
    ops::MEMORY_SOURCE_INGEST,
    ops::MEMORY_CONTEXT_PLAN,
    ops::MEMORY_CONTEXT_EXPAND,
    ops::MEMORY_CONTEXT_CONTINUE,
    ops::MEMORY_CONTEXT_COMPARE,
    ops::MEMORY_SESSION_OPEN,
    ops::MEMORY_CHECKPOINT,
    ops::MEMORY_SESSION_RESUME,
    ops::MEMORY_SESSION_CLOSE,
    ops::MEMORY_INTEGRITY_CHECK,
    ops::MEMORY_DIAGNOSTICS,
    ops::MEMORY_MAINTENANCE,
    ops::MEMORY_SNAPSHOT_EXPORT,
    ops::MEMORY_SNAPSHOT_IMPORT,
    ops::MEMORY_SCOPES,
    ops::MEMORY_RETENTION,
];

/// Number of tools in [`TOOLS`].
pub const TOOL_COUNT: usize = TOOLS.len();

/// Top-level TOML shape.
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(default)]
pub struct Settings {
    pub server: ServerSettings,
    pub semantic: SemanticSettings,
    pub memory: MemorySettings,
    pub vaults: Vec<VaultSettings>,
}

impl Settings {
    pub fn parse(text: &str) -> Result<Self, toml::de::Error> {
        toml::from_str(text)
    }

    /// Structural validation shared by the router and worker.
    pub fn validate(&self) -> Result<(), String> {
        let bind = self
            .server
            .bind
            .parse::<SocketAddr>()
            .map_err(|error| format!("server.bind is not an IP:port address: {error}"))?;
        if self.server.allow_no_auth && !bind.ip().is_loopback() {
            return Err(
                "server.allow_no_auth is only allowed when server.bind is a loopback address"
                    .into(),
            );
        }
        if self.server.allow_no_auth && self.server.public_url.is_some() {
            return Err(
                "server.allow_no_auth cannot be used with a public_url; use a token and OAuth"
                    .into(),
            );
        }
        if self.server.trust_proxy_headers && !bind.ip().is_loopback() {
            return Err("server.trust_proxy_headers is only allowed with a loopback bind".into());
        }
        if let Some(public_url) = &self.server.public_url {
            validate_public_url(public_url)?;
        }
        if self.server.allowed_hosts.is_empty() {
            return Err("server.allowed_hosts must not be empty; it prevents DNS rebinding".into());
        }
        let store_dir = self.memory.store_dir.trim();
        if store_dir.is_empty()
            || Path::new(store_dir).is_absolute()
            || store_dir.split('/').any(|part| part == "..")
        {
            return Err(
                "memory.store_dir must be a relative path inside the vault without '..'".into(),
            );
        }
        if self.memory.max_note_bytes < 1024 {
            return Err("memory.max_note_bytes must be at least 1024".into());
        }
        if self.vaults.is_empty() {
            return Err("at least one [[vaults]] entry is required".into());
        }
        let mut seen = HashSet::new();
        for vault in &self.vaults {
            if vault.alias.trim().is_empty() {
                return Err("vault alias must not be empty".into());
            }
            if !vault
                .alias
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
            {
                return Err(format!(
                    "vault alias '{}' may only contain ASCII letters, digits, '-', '_' and '.'",
                    vault.alias
                ));
            }
            if !seen.insert(vault.alias.clone()) {
                return Err(format!("duplicate vault alias: {}", vault.alias));
            }
            if !vault.path.is_absolute() {
                return Err(format!(
                    "vault path must be absolute: {} ({})",
                    vault.alias,
                    vault.path.display()
                ));
            }
        }
        if let Some(default) = &self.server.default_vault
            && !self.vaults.iter().any(|v| &v.alias == default)
        {
            return Err(format!(
                "default_vault '{}' is not a configured vault",
                default
            ));
        }
        Ok(())
    }

    /// Resolve a tool's `vault` argument. A single-vault setup may omit it.
    pub fn vault(&self, alias: Option<&str>) -> Result<&VaultSettings, String> {
        if let Some(alias) = alias {
            return self
                .vaults
                .iter()
                .find(|v| v.alias == alias)
                .ok_or_else(|| {
                    format!(
                        "unknown vault '{}'; configured vaults: {}",
                        alias,
                        self.vault_aliases()
                    )
                });
        }
        if let Some(default) = &self.server.default_vault {
            return self
                .vaults
                .iter()
                .find(|v| &v.alias == default)
                .ok_or_else(|| format!("default_vault '{}' is not configured", default));
        }
        match self.vaults.as_slice() {
            [one] => Ok(one),
            [] => Err("no vaults configured".into()),
            _ => Err(format!(
                "vault is required when multiple vaults are configured: {}",
                self.vault_aliases()
            )),
        }
    }

    pub fn vault_aliases(&self) -> String {
        self.vaults
            .iter()
            .map(|v| v.alias.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct ServerSettings {
    pub bind: String,
    pub public_url: Option<String>,
    pub allowed_hosts: Vec<String>,
    /// Name of the environment variable that holds the bearer token. This is
    /// the variable name, never the token itself.
    pub token_env: String,
    pub token_file: Option<PathBuf>,
    pub allow_no_auth: bool,
    pub trust_proxy_headers: bool,
    pub core_bin: Option<PathBuf>,
    pub default_vault: Option<String>,
    pub request_timeout_secs: u64,
    pub semantic_timeout_secs: u64,
    pub reindex_timeout_secs: u64,
    pub max_output_bytes: usize,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self {
            bind: DEFAULT_BIND.into(),
            public_url: None,
            allowed_hosts: vec!["localhost".into(), "127.0.0.1".into(), "::1".into()],
            token_env: "VAULTORIUM_TOKEN".into(),
            token_file: None,
            allow_no_auth: false,
            trust_proxy_headers: false,
            core_bin: None,
            default_vault: None,
            request_timeout_secs: 60,
            semantic_timeout_secs: 180,
            reindex_timeout_secs: 900,
            max_output_bytes: DEFAULT_MAX_OUTPUT_BYTES,
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct SemanticSettings {
    pub enabled: bool,
    pub model_dir: PathBuf,
    pub index_dir: PathBuf,
    pub top_k: usize,
    pub max_chars: usize,
    pub auto_reindex_max_notes: usize,
    /// How long the router keeps the semantic cache worker warm after its last
    /// use. The worker exits after this idle period so total idle RAM returns
    /// to the router's footprint.
    pub cache_idle_seconds: u64,
}

impl Default for SemanticSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            model_dir: "/var/lib/vaultorium/models/potion-base-8M".into(),
            index_dir: "/var/lib/vaultorium/index".into(),
            top_k: 10,
            max_chars: 1_200,
            auto_reindex_max_notes: 500,
            cache_idle_seconds: 120,
        }
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct VaultSettings {
    pub alias: String,
    pub path: PathBuf,
    pub obsidian_name: Option<String>,
    pub read_only: bool,
    pub extensions: Vec<String>,
    pub exclude: Vec<String>,
}

impl Default for VaultSettings {
    fn default() -> Self {
        Self {
            alias: String::new(),
            path: PathBuf::new(),
            obsidian_name: None,
            read_only: false,
            extensions: vec![".md".into(), ".markdown".into()],
            exclude: vec![".obsidian".into(), ".trash".into(), ".git".into()],
        }
    }
}

impl VaultSettings {
    pub fn display_name(&self) -> &str {
        self.obsidian_name.as_deref().unwrap_or(&self.alias)
    }

    pub fn allows_extension(&self, path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        let ext = format!(".{}", ext.to_ascii_lowercase());
        self.extensions.iter().any(|allowed| allowed == &ext)
    }

    pub fn is_excluded(&self, path: &Path) -> bool {
        path.components().any(|component| {
            let part = component.as_os_str().to_string_lossy();
            self.exclude
                .iter()
                .any(|excluded| part == excluded.as_str())
        })
    }
}

// ---------------------------------------------------------------------------
// MCP tool arguments. These are the source of truth for the JSON schema that
// the router advertises and for the JSON that the worker parses.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct EmptyArgs {}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct VaultArgs {
    #[schemars(description = "Vault alias. Omit in a single-vault setup.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListNotesArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[schemars(description = "Only notes under this vault-relative folder.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[schemars(
        description = "Glob matched against the vault-relative path, e.g. 'Projects/**/*.md'."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub glob: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListFoldersArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateFolderArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReadNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[schemars(description = "Vault-relative note path, including extension.")]
    pub path: String,
    #[schemars(description = "Refuse to return more than this many content bytes.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct CreateNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    #[serde(default)]
    pub content: String,
    #[schemars(description = "Optional YAML frontmatter as a JSON object.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontmatter: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_dirs: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct UpdateNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    pub content: String,
    #[schemars(
        description = "Optional YAML frontmatter as a JSON object. Omit to leave existing frontmatter untouched."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frontmatter: Option<Value>,
    #[schemars(
        description = "Optimistic concurrency: reject if the current content hash differs."
    )]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_if_missing: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppendNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ensure_newline: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DeleteNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct MoveNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub from: String,
    pub to: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<bool>,
    #[schemars(description = "Rewrite wikilinks that resolve to the moved note. Default false.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update_links: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SearchNotesArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[schemars(
        description = "Plain text, quoted phrases, tag:foo, path:foo, file:foo, and -exclusions."
    )]
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub case_sensitive: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SemanticSearchArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub query: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GetLinksArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_unresolved: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct GetBacklinksArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct GetGraphArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[schemars(description = "Optional note path. Omit for the whole vault graph.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListTagsArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct NotesByTagArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub tag: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct FrontmatterArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SetFrontmatterArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    #[schemars(description = "Frontmatter object to write.")]
    pub frontmatter: Value,
    #[schemars(description = "Merge with existing frontmatter. Default true.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct DailyNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[schemars(description = "Date in YYYY-MM-DD. Defaults to today.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct AppendDailyNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub date: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListAttachmentsArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct ReadAttachmentArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OpenNoteArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ReindexArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListRecentNotesArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct OutlineArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListTasksArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[schemars(description = "open, done, or all. Defaults to open.")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct SetTaskStatusArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    #[schemars(description = "One-based line number containing a Markdown task checkbox.")]
    pub line: usize,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_hash: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListUnresolvedLinksArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListTrashArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListPropertiesArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct ListOrphanNotesArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct WriteAttachmentArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
    #[schemars(description = "Base64-encoded attachment bytes, at most 8 MiB decoded.")]
    pub content_base64: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_dirs: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct DeleteAttachmentArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
pub struct RestoreTrashArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vault: Option<String>,
    #[schemars(description = "Vault-relative path inside .trash, as returned by list_trash.")]
    pub trash_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overwrite: Option<bool>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
pub struct MemorySettings {
    pub enabled: bool,
    pub store_dir: String,
    pub max_note_bytes: usize,
}

impl Default for MemorySettings {
    fn default() -> Self {
        Self {
            enabled: true,
            store_dir: ".vaultorium/memories".into(),
            max_note_bytes: 8 * 1024 * 1024,
        }
    }
}

// ---------------------------------------------------------------------------
// Memory engine tools. One shared service backs every tool.
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySearchArgs {
    /// Vault alias. Optional in a single-vault setup.
    pub vault: Option<String>,
    pub query: String,
    /// Maximum results. Defaults to 10, capped at 100.
    pub limit: Option<u32>,
    /// Valid time to query, RFC 3339 or YYYY-MM-DD.
    pub as_of: Option<String>,
    /// Knowledge time to query.
    pub as_of_knowledge: Option<String>,
    /// active (default), history, or all.
    pub status: Option<String>,
    pub entity: Option<String>,
    pub predicate: Option<String>,
    pub include_stale: Option<bool>,
    pub explain: Option<bool>,
    /// Exact-match filter on claim `scope` qualifiers, e.g. "project/vaultorium".
    pub scope: Option<String>,
    /// With `scope`, also include claims carrying the `global` scope. Defaults to true.
    pub include_global: Option<bool>,
    /// Include claims whose `expires_at` qualifier has passed. Defaults to false.
    pub include_expired: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRecallArgs {
    pub vault: Option<String>,
    pub query: String,
    pub limit: Option<u32>,
    pub as_of: Option<String>,
    /// Exact-match filter on claim `scope` qualifiers.
    pub scope: Option<String>,
    /// With `scope`, also include `global` claims. Defaults to true.
    pub include_global: Option<bool>,
    /// Also return claims whose `expires_at` has passed. Defaults to false.
    pub include_expired: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRetainArgs {
    pub vault: Option<String>,
    pub subject: String,
    pub predicate: String,
    pub object: Option<String>,
    /// Use instead of object to store a non-entity value.
    pub literal: Option<String>,
    pub note: Option<String>,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub observed_at: Option<String>,
    pub qualifiers: Option<BTreeMap<String, String>>,
    pub authority: Option<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryCorrectArgs {
    pub vault: Option<String>,
    pub claim_id: String,
    pub object: Option<String>,
    pub literal: Option<String>,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryForgetArgs {
    pub vault: Option<String>,
    /// claim, assertion, or document.
    pub scope: String,
    pub id: String,
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryEvolutionArgs {
    pub vault: Option<String>,
    pub topic: Option<String>,
    pub entity: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryTimelineArgs {
    pub vault: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
    pub entity: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryEntityArgs {
    pub vault: Option<String>,
    pub name: String,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRelationsArgs {
    pub vault: Option<String>,
    pub entity: String,
    pub depth: Option<u32>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryEvidenceArgs {
    pub vault: Option<String>,
    pub claim_id: String,
    pub include_historical: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryContradictionsArgs {
    pub vault: Option<String>,
    pub status: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryConsolidateArgs {
    pub vault: Option<String>,
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryContextArgs {
    pub vault: Option<String>,
    pub query: String,
    /// Token budget. Defaults to 2000, capped at 100000.
    pub budget: Option<u32>,
    pub as_of: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryStatusArgs {
    pub vault: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRebuildArgs {
    pub vault: Option<String>,
    pub prune: Option<bool>,
    pub force: Option<bool>,
    pub vacuum: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryExplainArgs {
    pub vault: Option<String>,
    pub query: String,
    pub limit: Option<u32>,
    pub as_of: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryInspectArgs {
    pub vault: Option<String>,
    pub claim_id: String,
    /// Include superseded and retracted assertions. Defaults to true.
    pub include_history: Option<bool>,
    /// Maximum event rows. Defaults to 20, capped at 100.
    pub event_limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryCompareArgs {
    pub vault: Option<String>,
    pub claim_a: String,
    pub claim_b: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryValidateArgs {
    pub vault: Option<String>,
    /// Claims to validate. At most 100.
    pub claim_ids: Option<Vec<String>>,
    /// Search query selecting claims to validate. At most 50.
    pub query: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct BatchClaim {
    pub subject: String,
    pub predicate: String,
    pub object: Option<String>,
    /// Use instead of object to store a non-entity value.
    pub literal: Option<String>,
    pub note: Option<String>,
    pub valid_from: Option<String>,
    pub valid_until: Option<String>,
    pub observed_at: Option<String>,
    pub qualifiers: Option<BTreeMap<String, String>>,
    pub authority: Option<u8>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryBatchRetainArgs {
    pub vault: Option<String>,
    /// Claims to store in one pass. At most 100.
    pub claims: Vec<BatchClaim>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryGraphNeighborsArgs {
    pub vault: Option<String>,
    pub entity: String,
    /// both (default), outgoing, or incoming.
    pub direction: Option<String>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryGraphPathArgs {
    pub vault: Option<String>,
    pub from: String,
    pub to: String,
    /// Maximum hops. Defaults to 3, capped at 6.
    pub max_depth: Option<u32>,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryGraphExploreArgs {
    pub vault: Option<String>,
    pub entity: String,
    /// Traversal depth. Defaults to 2, capped at 3.
    pub depth: Option<u32>,
    /// Maximum nodes. Defaults to 50, capped at 200.
    pub node_limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryImpactArgs {
    pub vault: Option<String>,
    /// claim, entity, or document.
    pub scope: String,
    pub id: String,
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryVerifyEvidenceArgs {
    pub vault: Option<String>,
    /// Restrict verification to one claim's evidence.
    pub claim_id: Option<String>,
    /// Restrict verification to one document's evidence.
    pub document_id: Option<String>,
    /// Maximum evidence rows. Defaults to 200, capped at 1000.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryTraceArgs {
    pub vault: Option<String>,
    /// Trace a summary down to its claims and evidence.
    pub summary_id: Option<String>,
    /// Trace a claim up to dependent summaries and out to its evidence.
    pub claim_id: Option<String>,
    /// Summary expansion depth. Defaults to 2, capped at 4.
    pub max_depth: Option<u32>,
    /// Maximum rows per collection. Defaults to 100, capped at 500.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySourceInspectArgs {
    pub vault: Option<String>,
    /// Vault-relative path, current or historical.
    pub path: Option<String>,
    pub document_id: Option<String>,
    /// Maximum path-history and revision rows. Defaults to 20, capped at 200.
    pub history_limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySourceIngestArgs {
    pub vault: Option<String>,
    /// Vault-relative path of the source to index.
    pub path: String,
    /// Re-read and re-index even when the content hash is unchanged.
    pub force: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryContextPlanArgs {
    pub vault: Option<String>,
    pub query: String,
    /// Token budget. Defaults to 2000, capped at 100000.
    pub budget: Option<u32>,
    pub as_of: Option<String>,
    /// Maximum plan items returned. Defaults to 50, capped at 200.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryContextExpandArgs {
    pub vault: Option<String>,
    /// Expand a summary node into children, claims, and evidence.
    pub summary_id: Option<String>,
    /// Expand a single claim into its evidence.
    pub claim_id: Option<String>,
    /// Token budget. Defaults to 4000, capped at 100000.
    pub budget: Option<u32>,
    /// Expansion depth. Defaults to 2, capped at 4.
    pub max_depth: Option<u32>,
    /// Maximum rows per collection. Defaults to 100, capped at 500.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryContextContinueArgs {
    pub vault: Option<String>,
    /// Cursor returned by memory_context_plan or memory_context_continue.
    pub cursor: String,
    /// Items per page. Defaults to 20, capped at 200.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryContextCompareArgs {
    pub vault: Option<String>,
    pub query_a: String,
    /// Token budget for the first plan. Defaults to 2000.
    pub budget_a: Option<u32>,
    /// Second query. Defaults to query_a.
    pub query_b: Option<String>,
    /// Token budget for the second plan. Defaults to 8000.
    pub budget_b: Option<u32>,
    pub as_of: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySessionOpenArgs {
    pub vault: Option<String>,
    /// Who is working. Defaults to "agent".
    pub actor: Option<String>,
    pub title: Option<String>,
    /// Optional query for the initial context.
    pub query: Option<String>,
    /// Context budget. Defaults to 2000, capped at 100000.
    pub budget: Option<u32>,
    pub metadata: Option<BTreeMap<String, String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryCheckpointArgs {
    pub vault: Option<String>,
    pub session_id: String,
    /// What was learned or decided. Written to a Markdown checkpoint note.
    pub summary: String,
    /// Claims to write into the vault. At most 100.
    pub claims: Option<Vec<BatchClaim>>,
    /// Existing claims to link to this checkpoint without rewriting them. At most 200.
    pub claim_ids: Option<Vec<String>>,
    /// Free-form labels for the checkpoint. At most 20.
    pub labels: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySessionResumeArgs {
    pub vault: Option<String>,
    pub session_id: String,
    /// Optional query for a fresh context plan.
    pub query: Option<String>,
    /// Context budget. Defaults to the session budget.
    pub budget: Option<u32>,
    /// Maximum checkpoints and claims returned. Defaults to 20, capped at 200.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySessionCloseArgs {
    pub vault: Option<String>,
    pub session_id: String,
    /// Maximum candidate claims returned. Defaults to 50, capped at 200.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryIntegrityCheckArgs {
    pub vault: Option<String>,
    /// Maximum issues returned. Defaults to 50, capped at 500.
    pub limit: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryDiagnosticsArgs {
    pub vault: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryMaintenanceArgs {
    pub vault: Option<String>,
    /// Report what would run without changing state.
    pub dry_run: Option<bool>,
    /// Re-check source hashes. Defaults to true.
    pub revalidate: Option<bool>,
    /// Run SQLite ANALYZE. Defaults to true.
    pub analyze: Option<bool>,
    /// Run SQLite VACUUM.
    pub vacuum: Option<bool>,
    /// Rebuild the full-text index from active assertions.
    pub fts_rebuild: Option<bool>,
    /// Delete event rows older than the retention window. Destructive to the audit log.
    pub prune_events: Option<bool>,
    /// Event retention in days when pruning. Defaults to 30, capped at 3650.
    pub event_retention_days: Option<u32>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySnapshotExportArgs {
    pub vault: Option<String>,
    /// Vault-relative snapshot path. Defaults to memory.store_dir/snapshots.
    pub path: Option<String>,
    /// File name when no path is given.
    pub name: Option<String>,
    /// Include superseded and retracted assertions as an audit history array.
    pub include_history: Option<bool>,
    /// Replace an existing snapshot file. Defaults to false.
    pub overwrite: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemorySnapshotImportArgs {
    pub vault: Option<String>,
    /// Vault-relative path of the snapshot to materialize.
    pub path: String,
    /// Validate and report without writing notes or indexing.
    pub dry_run: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryScopesArgs {
    pub vault: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema)]
pub struct MemoryRetentionArgs {
    pub vault: Option<String>,
    /// List claims expiring within this many seconds (up to 100).
    pub expiring_within: Option<u64>,
}

// ---------------------------------------------------------------------------
// Worker protocol
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct CoreRequest {
    /// Protocol version the caller speaks. Requests without it are treated as
    /// version 1 so an older router still interoperates.
    #[serde(default = "core_protocol_version")]
    pub version: u32,
    pub op: String,
    pub args: Value,
}

/// Version of the router-to-worker request envelope.
pub const CORE_PROTOCOL_VERSION: u32 = 1;

fn core_protocol_version() -> u32 {
    CORE_PROTOCOL_VERSION
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CoreResponse {
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<CoreError>,
}

impl CoreResponse {
    pub fn ok(data: Value) -> Self {
        Self {
            ok: true,
            data: Some(data),
            error: None,
        }
    }

    pub fn err(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            ok: false,
            data: None,
            error: Some(CoreError {
                code: code.into(),
                message: message.into(),
                data: None,
            }),
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct CoreError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

/// Validate a public origin. Public deployments must use HTTPS; plain HTTP is
/// only accepted for loopback origins used during local testing.
pub fn validate_public_url(value: &str) -> Result<(), String> {
    let value = value.trim();
    let (scheme, rest) = value
        .split_once("://")
        .ok_or_else(|| "public_url must start with https:// or http://".to_string())?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "https" && scheme != "http" {
        return Err("public_url must start with https:// or http://".into());
    }
    if rest.is_empty() || rest.starts_with('/') {
        return Err("public_url must include a host".into());
    }
    if rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return Err("public_url must be an origin without a path, query, or fragment".into());
    }
    if rest.contains('@') {
        return Err("public_url must not contain user information".into());
    }
    let host = if let Some(rest) = rest.strip_prefix('[') {
        rest.split_once(']')
            .map(|(host, _)| format!("[{host}]"))
            .ok_or_else(|| "public_url has an invalid IPv6 host".to_string())?
    } else {
        rest.split(':').next().unwrap_or_default().to_string()
    };
    if host.is_empty() {
        return Err("public_url must include a host".into());
    }
    if scheme == "http" && !is_loopback_host(&host) {
        return Err("public_url must use HTTPS unless it is a loopback origin".into());
    }
    Ok(())
}

fn is_loopback_host(host: &str) -> bool {
    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::{Settings, TOOL_COUNT, TOOLS, VaultSettings, validate_public_url};

    fn settings() -> Settings {
        let mut settings = Settings::default();
        settings.vaults.push(VaultSettings {
            alias: "notes".into(),
            path: "/tmp/notes".into(),
            ..Default::default()
        });
        settings
    }

    #[test]
    fn rejects_unauthenticated_public_bind() {
        let mut settings = settings();
        settings.server.allow_no_auth = true;
        settings.server.bind = "0.0.0.0:8787".into();
        assert!(settings.validate().is_err());

        settings.server.bind = "127.0.0.1:8787".into();
        assert!(settings.validate().is_ok());

        settings.server.allowed_hosts.clear();
        assert!(settings.validate().is_err());
        settings = self::settings();
        settings.server.trust_proxy_headers = true;
        settings.server.bind = "0.0.0.0:8787".into();
        assert!(settings.validate().is_err());
    }

    #[test]
    fn public_urls_require_https_or_loopback() {
        assert!(validate_public_url("https://memory.example.com").is_ok());
        assert!(validate_public_url("http://127.0.0.1:8787").is_ok());
        assert!(validate_public_url("http://memory.example.com").is_err());
        assert!(validate_public_url("https://memory.example.com/path").is_err());
        assert!(validate_public_url("https://memory.example.com/").is_err());
    }

    #[test]
    fn tool_surface_is_unique_and_well_formed() {
        assert_eq!(TOOL_COUNT, TOOLS.len());
        let mut seen = HashSet::new();
        for tool in TOOLS {
            assert!(seen.insert(*tool), "duplicate tool name: {tool}");
            assert!(!tool.is_empty(), "empty tool name");
            assert!(
                tool.chars().all(|c| c.is_ascii_lowercase() || c == '_'),
                "tool name is not snake_case: {tool}"
            );
            assert!(
                !tool.starts_with('_') && !tool.ends_with('_'),
                "tool name has a dangling underscore: {tool}"
            );
        }
    }
}
