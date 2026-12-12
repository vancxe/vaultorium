# Public HTTPS tunnels

Vaultorium listens on `127.0.0.1:8787` and speaks plain HTTP. ChatGPT needs a public HTTPS origin, so put a TLS-terminating tunnel or reverse proxy in front of that loopback port. The application does not depend on a specific provider.

The tunnel must forward to the same host and port in `server.bind`. Set `server.public_url` to the public HTTPS origin so OAuth discovery and the MCP host check use the correct host. Add that hostname to `server.allowed_hosts`.

Set `server.trust_proxy_headers = true` only when the proxy overwrites `X-Forwarded-For`. With that flag, OAuth rate limiting uses the forwarded client address instead of the shared loopback peer.

```toml
[server]
public_url = "https://memory.example.com"
allowed_hosts = [
  "memory.example.com",
  "memory.example.com:443",
  "127.0.0.1",
  "127.0.0.1:8787",
]
```

## Choose a tunnel

| Option | Use when | Notes |
|---|---|---|
| Tailscale Funnel | You already use Tailscale | Handles TLS and DNS; the public hostname is the tailnet name. |
| Cloudflare Tunnel | You want a named tunnel and DNS control | A temporary tunnel works for testing; use a named tunnel for a stable host. |
| ngrok | You need a temporary URL | The free URL changes when the process restarts. |
| Caddy, Nginx, or Traefik | You run your own server | Terminate TLS at the proxy and forward to loopback. |

## Tailscale Funnel

Enable Funnel for the tailnet and allow HTTPS certificates. Then expose the loopback port:

```bash
tailscale funnel --bg 8787
tailscale funnel status
```

`status` prints the public origin, for example `https://your-device.your-tailnet.ts.net`. Put that origin in `public_url` and add the matching host to `allowed_hosts`. Tailscale handles TLS; only `tailscaled` listens on the public interface.

Stop the public endpoint with:

```bash
tailscale funnel reset
```

## Cloudflare Tunnel

A temporary tunnel is useful for a first test:

```bash
cloudflared tunnel --url http://127.0.0.1:8787
```

Cloudflare prints a `https://*.trycloudflare.com` URL. Add that host to `public_url` and `allowed_hosts`. The URL changes when the process restarts.

For a stable endpoint, create a named tunnel and a DNS record:

```bash
cloudflared tunnel create vaultorium
cloudflared tunnel route dns vaultorium mcp.example.com
cloudflared tunnel run --url http://127.0.0.1:8787 vaultorium
```

Run `cloudflared` as a systemd service so it starts at boot. Keep the Vaultorium service on loopback.

## ngrok or a reverse proxy

```bash
ngrok http 8787
```

Use the assigned `https://...` hostname in `public_url` and `allowed_hosts`. Caddy, Nginx, Traefik, and a VPS reverse proxy follow the same pattern:

```text
public HTTPS -> TLS terminator -> http://127.0.0.1:8787
```

Do not bind Vaultorium to `0.0.0.0` to replace the tunnel. The app expects a trusted HTTPS layer in front and still uses the static bearer token or OAuth 2.1 access tokens.

## Local-only

For a desktop or LAN-only install, leave `public_url` unset and keep the bind on `127.0.0.1:8787`. Use stdio for Claude Desktop, or connect a local MCP client to the loopback URL. You do not need a tunnel, DNS record, or public certificate.

## Check the tunnel

Run these checks after the service and tunnel start:

1. `systemctl is-active vaultorium`
2. `curl -fsS http://127.0.0.1:8787/health`
3. `curl -fsS https://your-public-host/health`
4. Connect the MCP client to `https://your-public-host/mcp` and call `list_vaults`.

If the public endpoint returns a host validation error, `public_url` and the hostname the tunnel forwards do not match. If it returns `401`, the token is missing or expired. Restart the service after changing the config.
