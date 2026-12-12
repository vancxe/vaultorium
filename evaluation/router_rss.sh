#!/usr/bin/env bash
# Measure the release router's RSS on Linux: idle, one MCP session, and an
# optional burst of tool calls.
#
#   evaluation/router_rss.sh [path-to-vaultorium] [idle-seconds] [tool-calls]
#
# The engine is not started for the idle measurement: the router must stay near
# its baseline. With tool-calls > 0 the script opens one MCP session over HTTP
# and calls list_vaults that many times, which exercises routing without
# spawning the engine worker.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="${1:-$ROOT/target/release/vaultorium}"
CORE="${VAULTORIUM_CORE_BIN:-$ROOT/target/release/vaultorium-core}"
IDLE="${2:-10}"
CALLS="${3:-0}"
PORT="${VAULTORIUM_RSS_PORT:-$((18000 + ($$ % 1000)))}"

if [[ ! -x "$BIN" ]]; then
  echo "missing router binary: $BIN" >&2
  exit 1
fi
if [[ ! -x "$CORE" ]]; then
  echo "missing core binary: $CORE" >&2
  exit 1
fi

TMP="$(mktemp -d)"
PID=""
cleanup() {
  if [[ -n "$PID" ]] && kill -0 "$PID" 2>/dev/null; then
    kill "$PID" 2>/dev/null || true
    wait "$PID" 2>/dev/null || true
  fi
  rm -rf "$TMP"
}
trap cleanup EXIT

mkdir -p "$TMP/vault"
printf '# Idle\n' > "$TMP/vault/Note.md"
cat > "$TMP/config.toml" <<EOF
[server]
bind = "127.0.0.1:$PORT"
allow_no_auth = true
core_bin = "$CORE"
allowed_hosts = ["127.0.0.1", "localhost"]

[memory]
store_dir = ".vaultorium/memories"

[[vaults]]
alias = "test"
path = "$TMP/vault"
EOF

"$BIN" --config "$TMP/config.toml" serve --bind "127.0.0.1:$PORT" >"$TMP/router.log" 2>&1 &
PID=$!

ready=0
for _ in $(seq 1 100); do
  if curl -fsS "http://127.0.0.1:$PORT/health" >/dev/null 2>&1; then
    ready=1
    break
  fi
  sleep 0.1
done
if [[ "$ready" != "1" ]]; then
  echo "router did not become ready" >&2
  cat "$TMP/router.log" >&2
  exit 1
fi

startup_kib="$(awk '/VmRSS/{print $2}' "/proc/$PID/status")"
sleep "$IDLE"
idle_kib="$(awk '/VmRSS/{print $2}' "/proc/$PID/status")"
peak_kib="$(awk '/VmHWM/{print $2}' "/proc/$PID/status")"

printf 'router_pid=%s\n' "$PID"
printf 'startup_kib=%s\n' "$startup_kib"
printf 'idle_kib=%s\n' "$idle_kib"
printf 'idle_kib_after_%ss=%s\n' "$IDLE" "$idle_kib"
printf 'peak_kib=%s\n' "$peak_kib"
printf 'idle_mib=%.2f\n' "$(awk -v kib="$idle_kib" 'BEGIN {print kib / 1024}')"
workers="$(pgrep -fc "$(basename "$CORE")" 2>/dev/null || true)"
printf 'idle_worker_processes=%s\n' "${workers:-0}"
printf 'gate_mib=5.50\n'

if [[ "$CALLS" -gt 0 ]]; then
  hdr="$TMP/mcp.headers"
  body="$TMP/mcp.body"
  SID=""
  post() {
    curl -sS -X POST "http://127.0.0.1:$PORT/mcp" \
      -H 'Content-Type: application/json' \
      -H 'Accept: application/json, text/event-stream' \
      ${SID:+-H "Mcp-Session-Id: $SID"} \
      -D "$hdr" -o "$body" -d "$1" || true
  }
  post '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"router-rss","version":"1"}}}'
  SID="$(awk 'BEGIN{IGNORECASE=1} /^mcp-session-id:/{gsub("\r",""); print $2}' "$hdr" | tail -1)"
  if [[ -z "$SID" ]]; then
    echo "mcp initialize did not return a session id" >&2
    cat "$body" >&2 || true
    exit 1
  fi
  post '{"jsonrpc":"2.0","method":"notifications/initialized"}'
  session_kib="$(awk '/VmRSS/{print $2}' "/proc/$PID/status")"
  printf 'session_kib=%s\n' "$session_kib"
  printf 'session_mib=%.2f\n' "$(awk -v kib="$session_kib" 'BEGIN {print kib / 1024}')"
  i=0
  while [[ "$i" -lt "$CALLS" ]]; do
    i=$((i + 1))
    post "$(printf '{"jsonrpc":"2.0","id":%d,"method":"tools/call","params":{"name":"list_vaults","arguments":{}}}' "$((i + 1))")"
    if grep -q '"error"' "$body"; then
      echo "tool call $i failed: $(cat "$body")" >&2
      exit 1
    fi
  done
  calls_kib="$(awk '/VmRSS/{print $2}' "/proc/$PID/status")"
  printf 'calls=%s\n' "$CALLS"
  printf 'calls_kib=%s\n' "$calls_kib"
  printf 'calls_mib=%.2f\n' "$(awk -v kib="$calls_kib" 'BEGIN {print kib / 1024}')"
fi
