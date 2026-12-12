#!/usr/bin/env bash
set -euo pipefail

# Vaultorium installer.
#
# One command, no prompts:
#   curl -fsSL https://github.com/vancxe/vaultorium/releases/latest/download/install.sh \
#     | bash -s -- --user
#
# Two modes share one release-first installer:
#   root mode  system install: binaries in /usr/local/bin, a vaultorium service
#              user, a systemd unit, a /health check.
#   user mode  per-user install: binaries in ~/.local/bin, XDG config and state,
#              no root, no service account, no systemd.
#
# Both modes take the published release asset for this platform when one
# exists, verify its .sha256, and fall back to a source build otherwise.
# Mode, vault, and paths are detected when no flag is given, so the command
# above is the whole setup. A container without systemd gets a per-user
# install with a warning instead of a failure.
#
# Run with --help for options and the environment contract.

DEFAULT_REPO="vancxe/vaultorium"

# ---- terminal output ------------------------------------------------------
# Color and the animated spinner need a terminal on stderr, a terminal that
# speaks ANSI, and no explicit opt-out. Everything else stays plain text.

ESC=""
C_RESET=""
C_OK=""
C_WARN=""
C_ERR=""
COLOR=0
SPIN_PID=""
SPIN_MSG=""
SPIN_FILE=""
SPIN_START=0
CLEAR_WIDTH=79

init_output() {
  if [ -t 2 ] && [ "${TERM:-dumb}" != "dumb" ] &&
    [ -z "${NO_COLOR:-}" ] && [ -z "${VAULTORIUM_PLAIN:-}" ]; then
    COLOR=1
    ESC="$(printf '\033')"
    C_RESET="${ESC}[0m"
    C_OK="${ESC}[32m"
    C_WARN="${ESC}[33m"
    C_ERR="${ESC}[31m"
  fi
  # Never pad past the right edge: a wrapped erase would move the cursor to
  # the next line and leave the spinner behind.
  local width=""
  local size=""
  if [ -n "${COLUMNS:-}" ]; then
    width="$COLUMNS"
  fi
  if [ -z "$width" ] && have stty; then
    size="$(stty size 2>/dev/null </dev/tty || true)"
    case "$size" in
      *' ') width="${size#* }" ;;
    esac
  fi
  case "$width" in
    '' | *[!0-9]*) width=80 ;;
  esac
  if [ "$width" -lt 20 ]; then
    width=80
  fi
  CLEAR_WIDTH=$((width - 1))
  if [ "$CLEAR_WIDTH" -gt 100 ]; then
    CLEAR_WIDTH=100
  fi
}

# Erase the spinner line before another writer uses stderr. The spinner
# redraws on its next tick, so this only removes the half-written frame.
# Spaces and a carriage return keep this independent of terminal width.
clear_spin_line() {
  if [ -n "$SPIN_PID" ] && [ "$COLOR" = 1 ]; then
    printf '\r%*s\r' "$CLEAR_WIDTH" '' >&2
  fi
}

log() {
  if [ "${QUIET:-0}" = 1 ]; then
    return 0
  fi
  clear_spin_line
  printf '[install] %s%s%s %s\n' "$C_OK" "ok" "$C_RESET" "$*"
}

warn() {
  clear_spin_line
  printf '[install] %s%s%s %s\n' "$C_WARN" "warn" "$C_RESET" "$*" >&2
}

print_error() {
  clear_spin_line
  printf '[install] %s%s%s %s\n' "$C_ERR" "error" "$C_RESET" "$*" >&2
}

die() {
  stop_spin_silent
  print_error "$*"
  exit 1
}

have() { command -v "$1" >/dev/null 2>&1; }

# Start a background frame printer. With a file argument it also reports the
# bytes transferred, so a slow release download still looks alive.
start_spin() {
  local msg="$1"
  local file="${2:-}"
  SPIN_MSG="$msg"
  SPIN_FILE="$file"
  if [ "${QUIET:-0}" = 1 ]; then
    return 0
  fi
  if [ "$COLOR" != 1 ]; then
    printf '[install] .. %s\n' "$msg"
    return 0
  fi
  if [ -n "$SPIN_PID" ]; then
    stop_spin_silent
  fi
  SPIN_START=$SECONDS
  (
    frames='⠋⠙⠹⠸⠼⠴⠦⠧⠇⠏'
    case "${LC_ALL:-${LC_CTYPE:-${LANG:-}}}" in
      *UTF-8* | *utf8* | *UTF8*) ;;
      *) frames="|/-\\" ;;
    esac
    start_seconds=$SPIN_START
    tick=0
    extra=""
    label="$SPIN_MSG"
    while :; do
      frame="${frames%"${frames#?}"}"
      frames="${frames#?}${frame}"
      # Reading the partial file is cheap but spawning wc every 100 ms is
      # not; refresh the transferred size every fifth frame.
      if [ -n "$SPIN_FILE" ] && [ $((tick % 5)) -eq 0 ]; then
        if [ -f "$SPIN_FILE" ]; then
          bytes="$(wc -c <"$SPIN_FILE" 2>/dev/null || printf 0)"
          whole=$((bytes / 1048576))
          frac=$(((bytes % 1048576) * 10 / 1048576))
          extra="  ${whole}.${frac} MB"
        fi
      fi
      elapsed=$((SECONDS - start_seconds))
      # Keep the animated line inside the terminal so the space-based erase
      # always cancels exactly one line.
      label="$SPIN_MSG"
      max=$((CLEAR_WIDTH - ${#elapsed} - ${#extra} - 5))
      if [ "$max" -lt 4 ]; then
        max=4
      fi
      if [ "${#label}" -gt "$max" ]; then
        label="${label:0:$max}"
      fi
      printf '\r%*s\r%s%s%s %s  %ss%s' \
        "$CLEAR_WIDTH" '' "${ESC}[36m" "$frame" "$C_RESET" "$label" "$elapsed" "$extra" >&2
      tick=$((tick + 1))
      sleep 0.1
    done
  ) &
  SPIN_PID=$!
}

stop_spin_silent() {
  if [ -n "$SPIN_PID" ]; then
    kill "$SPIN_PID" 2>/dev/null || true
    wait "$SPIN_PID" 2>/dev/null || true
    SPIN_PID=""
    if [ "$COLOR" = 1 ]; then
      printf '\r%*s\r' "$CLEAR_WIDTH" '' >&2
    fi
  fi
}

# stop_spin ok|warn|fail [detail]
stop_spin() {
  local status="$1"
  local detail="${2:-}"
  local msg="$SPIN_MSG"
  stop_spin_silent
  SPIN_MSG=""
  SPIN_FILE=""
  case "$status" in
    ok)
      if [ "${QUIET:-0}" != 1 ]; then
        if [ -n "$detail" ]; then
          log "$msg ($detail)"
        else
          log "$msg"
        fi
      fi
      ;;
    warn)
      if [ -n "$detail" ]; then
        warn "$msg ($detail)"
      else
        warn "$msg"
      fi
      ;;
    fail)
      if [ -n "$detail" ]; then
        print_error "$msg ($detail)"
      else
        print_error "$msg"
      fi
      ;;
  esac
}

usage() {
  cat <<'USAGE'
Vaultorium installer: release asset when available, source build otherwise.

Usage: install.sh [options]

Options:
  --user                Install for the current user (no root, no systemd).
  --vault <path>        Obsidian vault to serve. Defaults to an existing
                        Obsidian vault in your home, or a new default vault.
  --public-url <url>    Public HTTPS origin, e.g. https://memory.example.com.
  --prefix <dir>        Directory that receives vaultorium and vaultorium-core.
  --version <tag>       Release tag (vX.Y.Z) or "latest". Default: latest.
  --channel <channel>   auto (default), release, or source.
  --repo <owner/name>   Repository that publishes the release.
                        Default: vancxe/vaultorium.
  --no-connect          Do not configure Claude Desktop automatically.
  --quiet               Only warnings, errors, and the final summary.
  --help                Print this help and exit.

Modes:
  The default is root mode when run as uid 0 and systemd is running, and user
  mode otherwise. A container without systemd falls back to user mode with a
  warning instead of failing. Root mode installs a systemd unit and the
  vaultorium service user. User mode installs only into your own home and
  never escalates.

  root  binaries /usr/local/bin, config /etc/vaultorium,
        state /var/lib/vaultorium, vault /srv/vaultorium/vaults/notes
  user  binaries ~/.local/bin, config $XDG_CONFIG_HOME/vaultorium,
        state $XDG_STATE_HOME/vaultorium, vault ~/vaultorium-vault

Environment (a flag always wins over the matching variable):
  VAULTORIUM_MODE=root|user     Install mode; default follows the host.
  VAULTORIUM_VAULT              Vault path.
  VAULTORIUM_PUBLIC_URL         Public HTTPS origin.
  VAULTORIUM_BIND               Listen address. Default: 127.0.0.1:8787.
  VAULTORIUM_ALIAS              Vault alias. Default: notes.
  VAULTORIUM_SEMANTIC=auto|1|0  Enable semantic search and its model.
  VAULTORIUM_PREFIX             Binary directory.
  VAULTORIUM_ETC                Config directory.
  VAULTORIUM_STATE              State directory (models, index, logs).
  VAULTORIUM_USER               Service account name (root mode).
  VAULTORIUM_GROUP              Service group name (root mode).
  VAULTORIUM_SERVICE            systemd unit name (root mode).
  VAULTORIUM_SKIP_SYSTEMD=1     No unit; run a foreground server for /health.
                                With auto mode this selects a user install.
  VAULTORIUM_SKIP_BUILD=1       Never compile; use the release asset or the
                                existing target/release binaries.
  VAULTORIUM_CHANNEL            auto|release|source.
  VAULTORIUM_VERSION            Release tag or "latest".
  VAULTORIUM_REPO               owner/name.
  VAULTORIUM_NO_CONNECT=1       Skip Claude Desktop auto-configuration.
  VAULTORIUM_QUIET=1            Only warnings, errors, and the summary.
  VAULTORIUM_NO_UPDATE_CHECK=1  Skip the release version comparison.
  VAULTORIUM_PLAIN=1            Plain output: no color and no spinner.

Examples:
  curl -fsSL https://github.com/vancxe/vaultorium/releases/latest/download/install.sh \
    | bash -s -- --user
  scripts/install.sh --user --vault "$HOME/Obsidian"
  sudo VAULTORIUM_VAULT=/srv/vaultorium/vaults/notes scripts/install.sh
USAGE
}

usage_error() {
  printf '[install] %serror%s %s\n' "$C_ERR" "$C_RESET" "$*" >&2
  exit 2
}

need_value() {
  if [ $# -lt 2 ] || [ -z "$2" ] || [ "${2#--}" != "$2" ]; then
    printf '[install] error: %s requires a value\n' "$1" >&2
    usage >&2
    exit 2
  fi
}

missing_value() {
  printf '[install] error: %s requires a value\n' "${1%%=*}" >&2
  usage >&2
  exit 2
}

MODE="${VAULTORIUM_MODE:-}"
CHANNEL="${VAULTORIUM_CHANNEL:-auto}"
VERSION="${VAULTORIUM_VERSION:-latest}"
REPO="${VAULTORIUM_REPO:-$DEFAULT_REPO}"
VAULT="${VAULTORIUM_VAULT:-}"
VAULT_SOURCE=""
if [ -n "$VAULT" ]; then
  VAULT_SOURCE="env"
fi
PUBLIC_URL="${VAULTORIUM_PUBLIC_URL:-}"
BIND="${VAULTORIUM_BIND:-127.0.0.1:8787}"
ALIAS="${VAULTORIUM_ALIAS:-notes}"
SEMANTIC="${VAULTORIUM_SEMANTIC:-auto}"
PREFIX="${VAULTORIUM_PREFIX:-}"
ETC="${VAULTORIUM_ETC:-}"
STATE="${VAULTORIUM_STATE:-}"
SERVICE_USER="${VAULTORIUM_USER:-vaultorium}"
SERVICE_GROUP="${VAULTORIUM_GROUP:-vaultorium}"
SERVICE_NAME="${VAULTORIUM_SERVICE:-vaultorium}"
SKIP_SYSTEMD="${VAULTORIUM_SKIP_SYSTEMD:-0}"
SKIP_BUILD="${VAULTORIUM_SKIP_BUILD:-0}"
NO_CONNECT="${VAULTORIUM_NO_CONNECT:-0}"
QUIET="${VAULTORIUM_QUIET:-0}"
NO_UPDATE_CHECK="${VAULTORIUM_NO_UPDATE_CHECK:-0}"

while [ $# -gt 0 ]; do
  arg="$1"
  case "$arg" in
    --help | -h)
      usage
      exit 0
      ;;
    --user)
      MODE=user
      shift
      ;;
    --no-connect)
      NO_CONNECT=1
      shift
      ;;
    --quiet)
      QUIET=1
      shift
      ;;
    --vault)
      need_value "$@"
      VAULT="$2"
      VAULT_SOURCE=flag
      shift 2
      ;;
    --vault=*)
      VAULT="${arg#*=}"
      [ -n "$VAULT" ] || missing_value "$arg"
      VAULT_SOURCE=flag
      shift
      ;;
    --public-url)
      need_value "$@"
      PUBLIC_URL="$2"
      shift 2
      ;;
    --public-url=*)
      PUBLIC_URL="${arg#*=}"
      [ -n "$PUBLIC_URL" ] || missing_value "$arg"
      shift
      ;;
    --prefix)
      need_value "$@"
      PREFIX="$2"
      shift 2
      ;;
    --prefix=*)
      PREFIX="${arg#*=}"
      [ -n "$PREFIX" ] || missing_value "$arg"
      shift
      ;;
    --version)
      need_value "$@"
      VERSION="$2"
      shift 2
      ;;
    --version=*)
      VERSION="${arg#*=}"
      [ -n "$VERSION" ] || missing_value "$arg"
      shift
      ;;
    --channel)
      need_value "$@"
      CHANNEL="$2"
      shift 2
      ;;
    --channel=*)
      CHANNEL="${arg#*=}"
      [ -n "$CHANNEL" ] || missing_value "$arg"
      shift
      ;;
    --repo)
      need_value "$@"
      REPO="$2"
      shift 2
      ;;
    --repo=*)
      REPO="${arg#*=}"
      [ -n "$REPO" ] || missing_value "$arg"
      shift
      ;;
    -*)
      printf '[install] error: unknown option: %s\n' "$arg" >&2
      usage >&2
      exit 2
      ;;
    *)
      printf '[install] error: unexpected argument: %s\n' "$arg" >&2
      usage >&2
      exit 2
      ;;
  esac
done

init_output

case "$MODE" in
  "" | root | user) ;;
  *)
    usage_error "mode must be root or user, got: $MODE; pass --user for a per-user install"
    ;;
esac

case "$CHANNEL" in
  auto | release | source) ;;
  *)
    usage_error "channel must be auto, release, or source, got: $CHANNEL; pass --channel auto"
    ;;
esac

case "$SKIP_SYSTEMD" in
  0 | 1) ;;
  *) usage_error "VAULTORIUM_SKIP_SYSTEMD must be 0 or 1, got: $SKIP_SYSTEMD" ;;
esac

case "$SKIP_BUILD" in
  0 | 1) ;;
  *) usage_error "VAULTORIUM_SKIP_BUILD must be 0 or 1, got: $SKIP_BUILD" ;;
esac

case "$NO_CONNECT" in
  0 | 1) ;;
  *) usage_error "VAULTORIUM_NO_CONNECT must be 0 or 1, got: $NO_CONNECT; unset it or pass --no-connect" ;;
esac

case "$QUIET" in
  0 | 1) ;;
  *) usage_error "VAULTORIUM_QUIET must be 0 or 1, got: $QUIET; unset it or pass --quiet" ;;
esac

case "$NO_UPDATE_CHECK" in
  0 | 1) ;;
  *) usage_error "VAULTORIUM_NO_UPDATE_CHECK must be 0 or 1, got: $NO_UPDATE_CHECK" ;;
esac

if [[ ! "$REPO" =~ ^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$ ]]; then
  usage_error "--repo must look like owner/name, got: $REPO"
fi
RELEASES_URL="https://github.com/$REPO/releases"

# The checkout is optional: a release install can run from a piped script.
SCRIPT_PATH="${BASH_SOURCE[0]:-}"
ROOT=""
if [ -n "$SCRIPT_PATH" ] && [ -f "$SCRIPT_PATH" ]; then
  case "$SCRIPT_PATH" in
    */*) SCRIPT_DIR="${SCRIPT_PATH%/*}" ;;
    *) SCRIPT_DIR="." ;;
  esac
  ROOT="$(cd "$SCRIPT_DIR/.." && pwd -P)"
fi
has_checkout() { [ -n "$ROOT" ] && [ -f "$ROOT/Cargo.toml" ] && [ -d "$ROOT/crates/vaultorium" ]; }

abs_path() {
  if have realpath && realpath -m -- "$1" >/dev/null 2>&1; then
    realpath -m -- "$1"
  else
    printf '%s' "$1"
  fi
}

expand_tilde() {
  case "$1" in
    "~")
      printf '%s' "${HOME:-~}"
      ;;
    *)
      if [ -n "${HOME:-}" ] && [ "${1#\~/}" != "$1" ]; then
        printf '%s/%s' "$HOME" "${1#\~/}"
      else
        printf '%s' "$1"
      fi
      ;;
  esac
}

# ---- cleanup and failure reporting ---------------------------------------

WORK_DIR=""
STAGE_DIR=""
SERVER_PID=""
STEP="checking the host"
INSTALLED_FROM=""
LAST_FETCH_URL=""
LAST_FETCH_CODE=0

on_exit() { # exit status passed by the trap command below
  local exit_status
  exit_status="$1"
  trap - EXIT INT TERM HUP
  stop_spin_silent
  if [ -n "$SERVER_PID" ]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
    SERVER_PID=""
  fi
  if [ -n "$STAGE_DIR" ]; then
    rm -rf -- "$STAGE_DIR" || true
    STAGE_DIR=""
  fi
  if [ -n "$WORK_DIR" ]; then
    rm -rf -- "$WORK_DIR" || true
    WORK_DIR=""
  fi
  if [ "$exit_status" -ne 0 ]; then
    printf '[install] %serror%s failed while %s\n' "$C_ERR" "$C_RESET" "$STEP" >&2
  fi
  exit "$exit_status"
}
trap 'on_exit $?' EXIT
trap 'exit 130' INT TERM HUP

# ---- platform and prerequisites ------------------------------------------

# Only two Linux triples have published assets. Anything else gets a clear
# message and exit 2 before any other work.
detect_triple() {
  local os
  local arch
  os="$(uname -s 2>/dev/null || true)"
  arch="$(uname -m 2>/dev/null || true)"
  case "$os:$arch" in
    Linux:x86_64 | Linux:amd64)
      printf '%s' "x86_64-unknown-linux-gnu"
      ;;
    Linux:aarch64 | Linux:arm64)
      printf '%s' "aarch64-unknown-linux-gnu"
      ;;
    *)
      printf '%s %s' "${os:-unknown}" "${arch:-unknown}"
      return 1
      ;;
  esac
}

STEP="detecting the platform"
if ! TRIPLE="$(detect_triple)"; then
  printf '\nVaultorium does not publish a build for this platform (detected: %s).\nSupported Linux platforms: x86_64 and aarch64.\nSee %s for the available assets.\n\n' \
    "$TRIPLE" "$RELEASES_URL" >&2
  exit 2
fi

# One message listing exactly the missing tools, never one failure per tool.
require_tools() {
  local missing=""
  if ! have curl && ! have wget; then
    missing="curl or wget"
  fi
  if ! have tar; then
    missing="${missing:+$missing, }tar"
  fi
  if ! have sha256sum && ! have shasum; then
    missing="${missing:+$missing, }sha256sum or shasum"
  fi
  if [ -n "$missing" ]; then
    die "missing required tools: $missing; install them with your package manager (for example: sudo apt-get install curl tar coreutils) and rerun"
  fi
}

STEP="checking required tools"
if [ "$CHANNEL" != "source" ]; then
  require_tools
fi

STEP="creating a temporary directory"
WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/vaultorium-install.XXXXXX")" ||
  die "could not create a temporary directory under ${TMPDIR:-/tmp}; set TMPDIR to a writable directory and rerun"

# ---- mode and paths -------------------------------------------------------

UID_NOW="$(id -u 2>/dev/null || printf 1)"
SYSTEMD_AVAILABLE=0
if have systemctl && [ -d /run/systemd/system ]; then
  SYSTEMD_AVAILABLE=1
fi

MODE_AUTO=0
if [ -z "$MODE" ]; then
  MODE_AUTO=1
  if [ "$UID_NOW" -eq 0 ] && [ "$SYSTEMD_AVAILABLE" = 1 ] && [ "$SKIP_SYSTEMD" != 1 ]; then
    MODE=root
  else
    MODE=user
  fi
fi

case "$MODE" in
  root | user) ;;
  *) usage_error "mode must be root or user, got: $MODE" ;;
esac

STEP="checking install permissions"
if [ "$MODE" = root ] && [ "$UID_NOW" -ne 0 ]; then
  die "root mode requires root; rerun with sudo, or pass --user for a per-user install"
fi

if [ "$MODE" = user ] && [ "$MODE_AUTO" = 1 ] && [ "$UID_NOW" -eq 0 ]; then
  if [ "$SKIP_SYSTEMD" = 1 ]; then
    warn "VAULTORIUM_SKIP_SYSTEMD=1 selects a per-user install; set VAULTORIUM_MODE=root to install system-wide without a unit"
  else
    warn "systemd is not running; falling back to a per-user install. Set VAULTORIUM_MODE=root and VAULTORIUM_SKIP_SYSTEMD=1 for a system-wide install without a unit"
  fi
fi

DEFAULT_VAULT=""
if [ "$MODE" = user ]; then
  [ -n "${HOME:-}" ] ||
    die "HOME is not set, so user mode cannot derive its defaults; set HOME (for example: export HOME=\"\$PWD\") and rerun"
  PREFIX="${PREFIX:-$HOME/.local/bin}"
  ETC="${ETC:-${XDG_CONFIG_HOME:-$HOME/.config}/vaultorium}"
  STATE="${STATE:-${XDG_STATE_HOME:-$HOME/.local/state}/vaultorium}"
  DEFAULT_VAULT="$HOME/vaultorium-vault"
else
  PREFIX="${PREFIX:-/usr/local/bin}"
  ETC="${ETC:-/etc/vaultorium}"
  STATE="${STATE:-/var/lib/vaultorium}"
  DEFAULT_VAULT="/srv/vaultorium/vaults/notes"
fi

# Every path argument accepts ~ and ~/.
PREFIX="$(expand_tilde "$PREFIX")"
ETC="$(expand_tilde "$ETC")"
STATE="$(expand_tilde "$STATE")"
VAULT="$(expand_tilde "$VAULT")"

# The first existing, non-empty Obsidian vault in the usual locations wins
# when neither --vault nor VAULTORIUM_VAULT named one.
detect_obsidian_vault() {
  local candidate
  [ -n "${HOME:-}" ] || return 1
  for candidate in \
    "$HOME/Obsidian" \
    "$HOME/Documents/Obsidian" \
    "$HOME/Obsidian Vault" \
    "$HOME/Documents/Obsidian Vault"; do
    if [ -d "$candidate" ] && [ -n "$(find "$candidate" -mindepth 1 -maxdepth 1 -print -quit 2>/dev/null)" ]; then
      printf '%s' "$candidate"
      return 0
    fi
  done
  return 1
}

if [ -z "$VAULT" ]; then
  if DETECTED_VAULT="$(detect_obsidian_vault)" && [ -n "$DETECTED_VAULT" ]; then
    VAULT="$DETECTED_VAULT"
    VAULT_SOURCE=detected
  else
    VAULT="$DEFAULT_VAULT"
    VAULT_SOURCE=default
  fi
fi

VAULT="$(abs_path "$VAULT")"
PREFIX="$(abs_path "$PREFIX")"
ETC="$(abs_path "$ETC")"
STATE="$(abs_path "$STATE")"
CONFIG="$ETC/config.toml"

case "$VAULT_SOURCE" in
  flag) log "vault: $VAULT (from --vault)" ;;
  env) log "vault: $VAULT (from VAULTORIUM_VAULT)" ;;
  detected) log "vault: $VAULT (detected existing Obsidian vault)" ;;
  default) log "vault: $VAULT (default; created on install)" ;;
  *) log "vault: $VAULT" ;;
esac

# An upgrade keeps the existing config, so the summary should report the
# public origin that config already serves.
if [ -z "$PUBLIC_URL" ] && [ -f "$CONFIG" ]; then
  PUBLIC_URL="$(sed -n 's/^[[:space:]]*public_url[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' "$CONFIG" | head -n 1)"
fi

# ---- release assets -------------------------------------------------------

# Three attempts in both branches. curl retries transient failures itself;
# wget gets the same budget through --tries. Proxies come from the standard
# HTTPS_PROXY/HTTP_PROXY environment variables in both tools.
fetch_url() { # url destination
  local url="$1"
  local dest="$2"
  local code=0
  LAST_FETCH_URL="$url"
  if have curl; then
    curl -fsL --retry 2 --retry-delay 1 --connect-timeout 5 --max-time 300 \
      -o "$dest" "$url" || code=$?
  elif have wget; then
    wget -q --tries=3 --waitretry=1 --connect-timeout=5 --read-timeout=300 \
      --timeout=300 -O "$dest" "$url" || code=$?
  else
    code=127
  fi
  LAST_FETCH_CODE="$code"
  if [ "$code" -ne 0 ]; then
    warn "download failed: $url (exit $code)"
    warn "check HTTPS_PROXY/HTTP_PROXY and your network connection, or a GitHub rate limit; then rerun this command"
    return "$code"
  fi
  return 0
}

sha256_file() {
  if have sha256sum; then
    sha256sum "$1" | awk '{ print $1; exit }'
  elif have shasum; then
    shasum -a 256 "$1" | awk '{ print $1; exit }'
  else
    return 1
  fi
}

# The latest release tag, read from the /releases/latest redirect. No API
# token and no API rate limit.
latest_tag() {
  local final=""
  if have curl; then
    final="$(curl -fsSIL --connect-timeout 5 --max-time 30 -o /dev/null \
      -w '%{url_effective}' "https://github.com/$REPO/releases/latest" 2>/dev/null || true)"
  elif have wget; then
    final="$(wget -S --spider -T 10 -t 2 -O /dev/null "https://github.com/$REPO/releases/latest" 2>&1 |
      awk '/^[[:space:]]*Location:/{ loc = $2 } END { print loc }' | tr -d '\r' || true)"
  fi
  case "$final" in
    */releases/tag/*) printf '%s' "${final##*/}" ;;
    *) return 1 ;;
  esac
}

# Asset versions to try, most authoritative first. Published assets are named
# vaultorium-<version>-<triple>.tar.gz, where <version> has no leading "v".
release_versions() {
  if [ "$VERSION" != "latest" ]; then
    printf '%s\n' "${VERSION#v}"
    return 0
  fi
  local tag
  if tag="$(latest_tag)" && [ -n "$tag" ]; then
    printf '%s\n' "${tag#v}"
  fi
  if has_checkout; then
    awk '
      /^\[workspace.package\]/ { block = 1; next }
      /^\[/ { block = 0 }
      block && $1 == "version" { value = $3; gsub(/"/, "", value); print value; exit }
    ' "$ROOT/Cargo.toml"
  fi
}

binary_version() { # executable
  local path="$1"
  local out
  [ -x "$path" ] || return 1
  out="$("$path" --version 2>/dev/null | awk 'NR == 1 { print $NF; exit }')" || return 1
  [ -n "$out" ] || return 1
  printf '%s' "$out"
}

# Stage both binaries inside the destination directory, prove they run, then
# rename them into place. A failure never leaves a half-written executable in
# the prefix, and an upgrade keeps the previous pair until the last moment.
install_binaries() { # router core
  local router="$1"
  local core="$2"
  local stage
  local old=""
  local new=""
  if [ ! -f "$router" ] || [ ! -f "$core" ]; then
    die "the release archive does not contain both vaultorium and vaultorium-core; rerun with --channel source"
  fi
  if [ ! -x "$router" ] || [ ! -x "$core" ]; then
    die "the downloaded binaries are not executable; rerun with --channel source to build for this host"
  fi
  if ! mkdir -p -- "$PREFIX"; then
    die "cannot create $PREFIX; pass --prefix <writable directory>"
  fi
  stage="$(mktemp -d "$PREFIX/.vaultorium-stage.XXXXXX")" ||
    die "cannot write to $PREFIX; pass --prefix <writable directory>"
  STAGE_DIR="$stage"
  cp -- "$router" "$stage/vaultorium" ||
    die "could not copy vaultorium into $stage; check free space in $PREFIX"
  cp -- "$core" "$stage/vaultorium-core" ||
    die "could not copy vaultorium-core into $stage; check free space in $PREFIX"
  chmod 0755 "$stage/vaultorium" "$stage/vaultorium-core" ||
    die "could not mark the new binaries executable; check the filesystem mount options for $PREFIX"
  if [ ! -x "$stage/vaultorium" ] || [ ! -x "$stage/vaultorium-core" ]; then
    die "the staged binaries are not executable; check the filesystem mount options for $PREFIX"
  fi
  if ! "$stage/vaultorium" --version >/dev/null 2>&1; then
    die "the new vaultorium binary does not run on this host; rerun with --channel source to build for this machine"
  fi
  if ! "$stage/vaultorium-core" --version >/dev/null 2>&1; then
    die "the new vaultorium-core binary does not run on this host; rerun with --channel source to build for this machine"
  fi
  old="$(binary_version "$PREFIX/vaultorium" || true)"
  mv -f -- "$stage/vaultorium" "$PREFIX/vaultorium" ||
    die "could not replace $PREFIX/vaultorium; stop any process holding it and rerun, or pass --prefix"
  mv -f -- "$stage/vaultorium-core" "$PREFIX/vaultorium-core" ||
    die "could not replace $PREFIX/vaultorium-core; stop any process holding it and rerun, or pass --prefix"
  rmdir -- "$stage" 2>/dev/null || rm -rf -- "$stage"
  STAGE_DIR=""
  new="$(binary_version "$PREFIX/vaultorium" || true)"
  if [ -n "$old" ] && [ -n "$new" ]; then
    log "upgrading $old -> $new"
  elif [ -n "$new" ]; then
    log "installed $new at $PREFIX/vaultorium and $PREFIX/vaultorium-core"
  else
    log "installed $PREFIX/vaultorium and $PREFIX/vaultorium-core"
  fi
}

install_release() {
  local versions
  local version
  local asset
  local base
  local url
  local expected
  local actual
  local router
  local core
  local line
  local lines
  local fail_kind="unknown"
  local fail_detail="no candidate asset was usable"
  local tmp="$WORK_DIR/release"
  local unpack="$tmp/unpack"

  versions="$(release_versions || true)"
  if [ -z "$versions" ]; then
    warn "no release version found for $REPO; see $RELEASES_URL or rerun with --channel source"
    return 1
  fi
  mkdir -p -- "$tmp"

  while IFS= read -r version; do
    [ -n "$version" ] || continue
    asset="vaultorium-$version-$TRIPLE.tar.gz"
    if [ "$VERSION" = "latest" ]; then
      base="https://github.com/$REPO/releases/latest/download"
    else
      base="https://github.com/$REPO/releases/download/$VERSION"
    fi
    url="$base/$asset"

    start_spin "downloading release" "$tmp/$asset"
    if ! fetch_url "$url" "$tmp/$asset"; then
      fail_kind="fetch"
      fail_detail="could not download $asset"
      stop_spin fail "release asset unavailable"
      continue
    fi
    stop_spin ok "$asset"

    start_spin "downloading checksum"
    if ! fetch_url "$url.sha256" "$tmp/$asset.sha256"; then
      fail_kind="fetch"
      fail_detail="could not download $asset.sha256"
      stop_spin fail "release checksum unavailable"
      continue
    fi
    stop_spin ok "$asset.sha256"

    start_spin "verifying checksum"
    expected="$(awk 'NR == 1 { print $1 }' "$tmp/$asset.sha256")"
    if ! actual="$(sha256_file "$tmp/$asset")"; then
      stop_spin fail "no sha256 tool available"
      die "cannot verify $asset; install sha256sum (coreutils) or shasum, or rerun with --channel source"
    fi
    if [ -z "$expected" ] || [ "$expected" != "$actual" ]; then
      fail_kind="checksum"
      fail_detail="checksum mismatch for $asset; the download was rejected"
      stop_spin fail "checksum mismatch"
      warn "checksum mismatch for $asset (expected ${expected:-none}, got $actual); refusing this asset"
      continue
    fi
    stop_spin ok "sha256 verified"

    start_spin "unpacking release"
    rm -rf -- "$unpack"
    mkdir -p -- "$unpack"
    if ! tar -xzf "$tmp/$asset" -C "$unpack" >"$tmp/tar.log" 2>&1; then
      fail_kind="unpack"
      fail_detail="could not unpack $asset"
      stop_spin fail "could not unpack $asset"
      lines=0
      while IFS= read -r line && [ "$lines" -lt 5 ]; do
        warn "$line"
        lines=$((lines + 1))
      done <"$tmp/tar.log"
      warn "cannot unpack the release; install gzip (or a tar with gzip support) and rerun, or use --channel source"
      continue
    fi
    stop_spin ok "unpacked $asset"

    router="$(find "$unpack" -maxdepth 2 -type f -name vaultorium -print | awk 'NR == 1 { print }')"
    core="$(find "$unpack" -maxdepth 2 -type f -name vaultorium-core -print | awk 'NR == 1 { print }')"
    if [ -z "$router" ] || [ -z "$core" ]; then
      fail_kind="missing-binaries"
      fail_detail="$asset does not contain both vaultorium and vaultorium-core"
      warn "$asset does not contain both vaultorium and vaultorium-core; refusing this asset"
      continue
    fi
    install_binaries "$router" "$core"
    INSTALLED_FROM="release $version"
    return 0
  done <<<"$versions"

  warn "no usable release asset for $REPO on $TRIPLE"
  case "$fail_kind" in
    fetch)
      if [ -n "$LAST_FETCH_URL" ]; then
        warn "last download: $LAST_FETCH_URL (exit $LAST_FETCH_CODE)"
        warn "check HTTPS_PROXY/HTTP_PROXY, network access, or a GitHub rate limit; then rerun this command"
      fi
      ;;
    unknown) ;;
    *)
      warn "release rejected: $fail_detail"
      ;;
  esac
  warn "see $RELEASES_URL, or rerun with --channel source to build from source instead"
  return 1
}

# ---- source and prebuilt binaries -----------------------------------------

target_dir() {
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    printf '%s' "$CARGO_TARGET_DIR/release"
  else
    printf '%s' "$ROOT/target/release"
  fi
}

build_from_source() {
  has_checkout ||
    die "a source build needs the Vaultorium checkout; run this script from the repository, or use --channel release"
  have cargo ||
    die "a source build needs cargo; install Rust from https://rustup.rs, or rerun with --channel release"

  set -- --locked --release -p vaultorium -p vaultorium-core
  if [ "$SEMANTIC" = "1" ]; then
    set -- "$@" --features semantic
  fi
  log "source: cargo build $*"
  if ! (cd "$ROOT" && cargo build "$@"); then
    die "cargo build failed; fix the compiler error above, or rerun with --channel release"
  fi

  local target
  target="$(target_dir)"
  [ -x "$target/vaultorium" ] && [ -x "$target/vaultorium-core" ] ||
    die "cargo build did not produce both binaries in $target; rerun with --channel release"
  install_binaries "$target/vaultorium" "$target/vaultorium-core"
  INSTALLED_FROM="source build"
}

install_prebuilt() {
  local target
  has_checkout ||
    die "VAULTORIUM_SKIP_BUILD=1 needs a source checkout with prebuilt binaries, or a release install"
  target="$(target_dir)"
  [ -x "$target/vaultorium" ] && [ -x "$target/vaultorium-core" ] ||
    die "VAULTORIUM_SKIP_BUILD=1 but $target does not hold both binaries; rerun without it or use --channel release"
  install_binaries "$target/vaultorium" "$target/vaultorium-core"
  INSTALLED_FROM="prebuilt $target"
}

acquire_binaries() {
  case "$CHANNEL" in
    source)
      STEP="building from source"
      if [ "$SKIP_BUILD" = "1" ]; then
        install_prebuilt
      else
        build_from_source
      fi
      ;;
    release)
      STEP="installing the release"
      install_release ||
        die "--channel release found no usable asset for $REPO on $TRIPLE; see $RELEASES_URL, or rerun with --channel auto to build from source"
      ;;
    auto)
      STEP="installing the release"
      if install_release; then
        return 0
      fi
      warn "release install unavailable; using a source build"
      STEP="building from source"
      if [ "$SKIP_BUILD" = "1" ]; then
        install_prebuilt
      else
        build_from_source
      fi
      ;;
  esac
}

resolve_semantic() { # config path
  local value="$SEMANTIC"
  if [ "$value" = "auto" ]; then
    if [ -f "$1" ] &&
      grep -A8 '^\[semantic\]' "$1" 2>/dev/null |
      grep -Eq '^[[:space:]]*enabled[[:space:]]*=[[:space:]]*true'; then
      value=1
    else
      value=0
    fi
  fi
  case "$value" in
    0 | 1) printf '%s' "$value" ;;
    *)
      printf '[install] error: VAULTORIUM_SEMANTIC must be auto, 1, or 0; set it to auto, unset it, or pass no semantic flag\n' >&2
      exit 2
      ;;
  esac
}
SEMANTIC="$(resolve_semantic "$CONFIG")"

VAULT_CREATED=0

ensure_vault() { # optional owner group for a system install
  VAULT_CREATED=0
  if [ -e "$VAULT" ] && [ ! -d "$VAULT" ]; then
    die "the vault is not a directory: $VAULT; pass --vault <directory>"
  fi
  if [ -d "$VAULT" ]; then
    return 0
  fi
  local parent
  case "$VAULT" in
    */*)
      parent="${VAULT%/*}"
      [ -n "$parent" ] || parent="/"
      ;;
    *) parent="." ;;
  esac
  # Create only missing parents. Never change an existing parent: it may be a
  # home directory that belongs to someone else.
  if [ ! -d "$parent" ]; then
    mkdir -p -- "$parent" ||
      die "cannot create $parent; pass --vault <path below a writable directory>"
  fi
  mkdir -p -- "$VAULT" ||
    die "cannot create the vault at $VAULT; pass --vault <writable directory>"
  if [ $# -ge 2 ]; then
    chown "$1:$2" "$VAULT" ||
      die "cannot hand $VAULT to $1:$2; create it first and grant access, or set VAULTORIUM_USER/VAULTORIUM_GROUP"
    chmod 0750 "$VAULT"
  fi
  VAULT_CREATED=1
  log "created vault at $VAULT"
}

CONFIG_CREATED=0

init_config() {
  CONFIG_CREATED=0
  if [ -f "$CONFIG" ]; then
    log "keeping existing $CONFIG and token (upgrade)"
    return 0
  fi
  set -- \
    --vault "$VAULT" \
    --alias "$ALIAS" \
    --bind "$BIND" \
    --state-dir "$STATE" \
    --token-file "$ETC/token" \
    --core-bin "$PREFIX/vaultorium-core"
  if [ -n "$PUBLIC_URL" ]; then
    set -- "$@" --public-url "$PUBLIC_URL"
  fi
  if [ "$SEMANTIC" = "1" ]; then
    set -- "$@" --semantic
  fi
  local cmd=("$PREFIX/vaultorium")
  if [ "$QUIET" = 1 ]; then
    cmd+=(--quiet)
  fi
  cmd+=(--config "$CONFIG" init)
  if ! "${cmd[@]}" "$@"; then
    die "could not create $CONFIG (see the error above); check --vault, --public-url, --bind, and permissions, then rerun"
  fi
  chmod 0600 "$CONFIG" "$ETC/token" ||
    die "could not set mode 0600 on $CONFIG and $ETC/token; check ownership of $ETC"
  CONFIG_CREATED=1
  log "generated $CONFIG and $ETC/token (mode 0600)"
}

download_semantic_model() {
  [ "$SEMANTIC" = "1" ] || return 0
  local model_dir="$STATE/models/potion-base-8M"
  [ -s "$model_dir/model.safetensors" ] && return 0
  if [ -n "$ROOT" ] && [ -f "$ROOT/scripts/download-model.sh" ]; then
    log "downloading the optional semantic model"
    if ! bash "$ROOT/scripts/download-model.sh" "$model_dir"; then
      warn "the semantic model download failed; rerun scripts/download-model.sh $model_dir, or set VAULTORIUM_SEMANTIC=0"
    fi
  else
    warn "semantic search is enabled but the model is missing; run scripts/download-model.sh $model_dir or set VAULTORIUM_SEMANTIC=0"
  fi
}

# Doctor runs with stdout captured so its report cannot fight the spinner.
# The report is printed once the check finishes, and a failure is fatal only
# because the caller turns it into an actionable die.
run_doctor() {
  local report="$WORK_DIR/doctor.log"
  local status=0
  STEP="running doctor"
  start_spin "running doctor"
  if [ "$QUIET" = 1 ]; then
    "$PREFIX/vaultorium" --quiet --config "$CONFIG" doctor >"$report" 2>&1 || status=$?
  else
    "$PREFIX/vaultorium" --config "$CONFIG" doctor >"$report" 2>&1 || status=$?
  fi
  if [ "$status" -eq 0 ]; then
    stop_spin ok
    if [ "$QUIET" != 1 ]; then
      cat "$report"
    fi
  else
    stop_spin fail "doctor reported a problem"
    cat "$report" >&2
  fi
  return "$status"
}

# Auto-configure Claude Desktop only when it is already installed. A failure
# is a warning with the exact command to run, never a fatal error.
CLAUDE_STATUS="not checked"

auto_connect() {
  if [ "$NO_CONNECT" = 1 ]; then
    CLAUDE_STATUS="skipped (--no-connect)"
    log "Claude Desktop: skipped (--no-connect)"
    return 0
  fi
  local claude_dir="${XDG_CONFIG_HOME:-${HOME:-}/.config}/Claude"
  if [ ! -d "$claude_dir" ]; then
    CLAUDE_STATUS="not detected (install Claude Desktop to use it)"
    return 0
  fi
  local report="$WORK_DIR/claude-connect.log"
  local status=0
  STEP="configuring Claude Desktop"
  start_spin "connecting Claude"
  "$PREFIX/vaultorium" --config "$CONFIG" connect claude-desktop --write >"$report" 2>&1 || status=$?
  if [ "$status" -eq 0 ]; then
    stop_spin ok
    CLAUDE_STATUS="connected (restart Claude Desktop)"
  else
    stop_spin warn "could not write the Claude Desktop config"
    cat "$report" >&2
    CLAUDE_STATUS="not configured; run: $PREFIX/vaultorium --config $CONFIG connect claude-desktop --write"
    warn "Claude Desktop was not configured; run $PREFIX/vaultorium --config $CONFIG connect claude-desktop --write yourself (this is not fatal)"
  fi
  return 0
}

# Compare the installed binary with the newest release tag. Only this network
# lookup is skipped by VAULTORIUM_NO_UPDATE_CHECK=1.
update_state() {
  local installed=""
  local latest=""
  if [ "$NO_UPDATE_CHECK" = 1 ]; then
    printf 'check skipped (VAULTORIUM_NO_UPDATE_CHECK=1)'
    return 0
  fi
  installed="$(binary_version "$PREFIX/vaultorium" || true)"
  if [ -z "$installed" ]; then
    printf 'unknown (could not read the installed version)'
    return 0
  fi
  if ! latest="$(latest_tag)" || [ -z "$latest" ]; then
    printf 'not checked (GitHub is unreachable)'
    return 0
  fi
  latest="${latest#v}"
  if [ "$installed" = "$latest" ]; then
    printf '%s is up to date' "$installed"
  else
    printf '%s is available; rerun this command to upgrade' "$latest"
  fi
}

# ---- root mode ------------------------------------------------------------

# An install created by an earlier version may keep the bearer token in the
# environment file instead of a token file; report what is actually in use.
token_desc() {
  if [ -f "$ETC/token" ]; then
    printf '%s' "$ETC/token (0600)"
  else
    printf '%s' "$ETC/env (VAULTORIUM_TOKEN, 0600)"
  fi
}

render_unit() { # destination
  local template=""
  if [ -n "$ROOT" ] && [ -f "$ROOT/deploy/vaultorium.service.template" ]; then
    template="$ROOT/deploy/vaultorium.service.template"
  else
    template="$WORK_DIR/vaultorium.service.template"
    # Fallback copy of deploy/vaultorium.service.template for a release-only
    # install with no checkout next to the script.
    cat >"$template" <<'UNIT'
[Unit]
Description=Vaultorium MCP server for Obsidian memory
Documentation=https://github.com/vancxe/vaultorium
After=network-online.target
Wants=network-online.target
StartLimitIntervalSec=0

[Service]
Type=simple
User=@USER@
Group=@GROUP@
WorkingDirectory=/
EnvironmentFile=-@ETC@/env
Environment=MALLOC_ARENA_MAX=1
Environment=RUST_LOG=info
ExecStart="@PREFIX@/vaultorium" serve --config "@ETC@/config.toml"
Restart=always
RestartSec=2
TimeoutStopSec=10
KillSignal=SIGTERM
NoNewPrivileges=yes
PrivateTmp=yes
PrivateDevices=yes
ProtectSystem=strict
ProtectHome=read-only
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
RestrictNamespaces=yes
LockPersonality=yes
RemoveIPC=yes
UMask=0077
ReadWritePaths="@STATE@" "@VAULT@"
MemoryAccounting=yes
MemoryHigh=256M
MemoryMax=512M
TasksMax=64
LimitNOFILE=65536
StandardOutput=journal
StandardError=journal
SyslogIdentifier=vaultorium

[Install]
WantedBy=multi-user.target
UNIT
  fi
  local sed_user sed_group sed_prefix sed_etc sed_state sed_vault
  sed_user="$(sed_replacement "$SERVICE_USER")"
  sed_group="$(sed_replacement "$SERVICE_GROUP")"
  sed_prefix="$(sed_replacement "$PREFIX")"
  sed_etc="$(sed_replacement "$ETC")"
  sed_state="$(sed_replacement "$STATE")"
  sed_vault="$(sed_replacement "$VAULT")"
  sed \
    -e "s|@USER@|$sed_user|g" \
    -e "s|@GROUP@|$sed_group|g" \
    -e "s|@PREFIX@|$sed_prefix|g" \
    -e "s|@ETC@|$sed_etc|g" \
    -e "s|@STATE@|$sed_state|g" \
    -e "s|@VAULT@|$sed_vault|g" \
    "$template" >"$1"
}

# Escape a value for sed replacement text and refuse values that cannot be
# represented in a systemd unit line.
sed_replacement() {
  case "$1" in
    *$'\n'* | *$'\r'*) die "a path or user name contains a newline: $(printf '%q' "$1")" ;;
  esac
  printf '%s' "$1" | sed -e 's/[\\&|]/\\&/g'
}

http_get() { # url
  if have curl; then
    curl -fsS --connect-timeout 5 --max-time 10 "$1"
  elif have wget; then
    wget -q -O - "$1"
  else
    return 127
  fi
}

run_root_mode() {
  if [ "$SKIP_SYSTEMD" = 1 ]; then
    log "mode: root (systemd skipped)"
  else
    log "mode: root (systemd install)"
  fi

  if [ "$SKIP_SYSTEMD" != 1 ]; then
    if ! have systemctl; then
      die "root mode needs systemctl; rerun with --user for a per-user install, or set VAULTORIUM_SKIP_SYSTEMD=1"
    fi
    if [ ! -d /run/systemd/system ]; then
      die "systemd is not running on this host; rerun with --user, or set VAULTORIUM_SKIP_SYSTEMD=1 for a manual install"
    fi
  fi

  acquire_binaries

  STEP="creating the service account"
  if ! getent group "$SERVICE_GROUP" >/dev/null 2>&1; then
    groupadd --system "$SERVICE_GROUP" ||
      die "could not create group $SERVICE_GROUP; run 'groupadd --system $SERVICE_GROUP', or set VAULTORIUM_GROUP"
  fi
  if ! id -u "$SERVICE_USER" >/dev/null 2>&1; then
    useradd --system --gid "$SERVICE_GROUP" --home-dir "$STATE" \
      --shell /usr/sbin/nologin "$SERVICE_USER" ||
      die "could not create user $SERVICE_USER; run 'useradd --system --gid $SERVICE_GROUP $SERVICE_USER', or set VAULTORIUM_USER"
  fi

  STEP="creating the config and state directories"
  mkdir -p -- "$ETC" "$STATE" "$STATE/models" "$STATE/index" ||
    die "could not create $ETC or $STATE; check permissions or set VAULTORIUM_ETC and VAULTORIUM_STATE"
  chown root:root "$ETC"
  chmod 0755 "$ETC"
  chown -R "$SERVICE_USER:$SERVICE_GROUP" "$STATE" ||
    die "could not hand $STATE to $SERVICE_USER:$SERVICE_GROUP; check the ownership of $STATE"
  chmod 0700 "$STATE" "$STATE/models" "$STATE/index"

  STEP="preparing the vault"
  ensure_vault "$SERVICE_USER" "$SERVICE_GROUP"

  if ! have runuser; then
    die "runuser is required to verify access for $SERVICE_USER; install util-linux, or rerun with --user"
  fi
  if ! runuser -u "$SERVICE_USER" -- test -r "$VAULT"; then
    cat >&2 <<EOF
The service user cannot read the existing vault: $VAULT

The installer does not change the ownership or permissions of an existing
vault or its parent directory. Grant explicit access, for example:

  setfacl -R -m u:$SERVICE_USER:rwX "$VAULT"

or pass --vault with a directory owned by $SERVICE_USER.
EOF
    die "the service user cannot read $VAULT; grant access with the setfacl command above, or rerun with --user"
  fi
  if ! runuser -u "$SERVICE_USER" -- test -w "$VAULT"; then
    cat >&2 <<EOF
The service user cannot write the existing vault: $VAULT

The installer does not change the ownership or permissions of an existing
vault or its parent directory. Grant explicit access, for example:

  setfacl -R -m u:$SERVICE_USER:rwX "$VAULT"

or pass --vault with a directory owned by $SERVICE_USER.
EOF
    die "the service user cannot write $VAULT; grant access with the setfacl command above, or rerun with --user"
  fi

  if [ "$VAULT_CREATED" = "1" ]; then
    printf '# Vaultorium Vault\n\nAdd Obsidian notes here, or point VAULTORIUM_VAULT at an existing vault.\n' \
      >"$VAULT/README.md"
    chown "$SERVICE_USER:$SERVICE_GROUP" "$VAULT/README.md"
  fi

  STEP="writing the config"
  init_config
  if [ "$CONFIG_CREATED" = "1" ]; then
    chown "$SERVICE_USER:$SERVICE_GROUP" "$CONFIG" "$ETC/token"
    chmod 0600 "$CONFIG" "$ETC/token"
  fi

  # An optional environment file is useful for RUST_LOG and a one-off
  # VAULTORIUM_OAUTH_PASSWORD. The bearer token normally lives in the token file.
  if [ ! -f "$ETC/env" ]; then
    (umask 077 && printf 'RUST_LOG=info\n' >"$ETC/env")
  fi
  if ! grep -q '^VAULTORIUM_OAUTH_PASSWORD=' "$ETC/env"; then
    local oauth_password
    oauth_password="$(head -c 32 /dev/urandom | base64 | tr -d '\r\n')"
    (umask 077 && printf 'VAULTORIUM_OAUTH_PASSWORD=%s\n' "$oauth_password" >>"$ETC/env")
  fi
  chmod 0600 "$ETC/env"
  chown root:root "$ETC/env"

  # Read the single variable doctor and the clients need instead of sourcing
  # the file, which would execute its contents as root.
  local env_password
  env_password="$(sed -n 's/^VAULTORIUM_OAUTH_PASSWORD=//p' "$ETC/env" | head -n 1)"
  if [ -n "$env_password" ]; then
    VAULTORIUM_OAUTH_PASSWORD="$env_password"
    export VAULTORIUM_OAUTH_PASSWORD
  fi

  if ! run_doctor; then
    die "doctor failed; fix the checks above, then rerun '$PREFIX/vaultorium --config $CONFIG doctor' or this installer"
  fi

  download_semantic_model
  if [ "$SEMANTIC" = "1" ]; then
    chown -R "$SERVICE_USER:$SERVICE_GROUP" "$STATE/models" "$STATE/index"
  fi

  if [ "$SKIP_SYSTEMD" != "1" ]; then
    STEP="installing the systemd unit"
    log "installing systemd unit $SERVICE_NAME"
    render_unit "/etc/systemd/system/$SERVICE_NAME.service" ||
      die "could not write /etc/systemd/system/$SERVICE_NAME.service; check permissions or set VAULTORIUM_SERVICE"
    systemctl daemon-reload ||
      die "'systemctl daemon-reload' failed; run it yourself, then rerun this installer"
    systemctl enable "$SERVICE_NAME" ||
      die "'systemctl enable $SERVICE_NAME' failed; run 'systemctl status $SERVICE_NAME' and retry"
    if systemctl is-active --quiet "$SERVICE_NAME" 2>/dev/null; then
      log "restarting active $SERVICE_NAME with the new binaries"
    fi
    systemctl restart "$SERVICE_NAME" ||
      die "'systemctl restart $SERVICE_NAME' failed; run 'journalctl -u $SERVICE_NAME -n 100' and retry"
    sleep 2
    if ! systemctl is-active --quiet "$SERVICE_NAME"; then
      if have journalctl; then
        journalctl -u "$SERVICE_NAME" -n 60 --no-pager >&2 || true
      fi
      die "$SERVICE_NAME failed to start; inspect 'journalctl -u $SERVICE_NAME -n 100', then rerun this installer"
    fi
  else
    log "starting a temporary foreground server (systemd skipped)"
    "$PREFIX/vaultorium" serve --config "$CONFIG" >"$STATE/manual.log" 2>&1 &
    SERVER_PID=$!
  fi

  STEP="checking the health endpoint"
  local port
  local local_url
  local attempt=0
  local healthy=0
  local bind_host
  port="${BIND##*:}"
  bind_host="${BIND%:*}"
  case "$bind_host" in
    "" | 0.0.0.0) bind_host="127.0.0.1" ;;
    "[::]" | "::") bind_host="[::1]" ;;
    \[*\]) : ;;
    *:*) bind_host="[$bind_host]" ;;
  esac
  local_url="${VAULTORIUM_LOCAL_URL:-http://$bind_host:$port}"
  while [ "$attempt" -lt 50 ]; do
    if http_get "$local_url/health" >/dev/null 2>&1; then
      healthy=1
      break
    fi
    attempt=$((attempt + 1))
    sleep 0.2
  done
  if [ "$healthy" != 1 ]; then
    if [ "$SKIP_SYSTEMD" != "1" ] && have journalctl; then
      journalctl -u "$SERVICE_NAME" -n 60 --no-pager >&2 || true
    fi
    die "no answer from $local_url/health; run 'journalctl -u $SERVICE_NAME -n 100' or start '$PREFIX/vaultorium serve --config $CONFIG' manually"
  fi
  if ! http_get "$local_url/health"; then
    die "the health check at $local_url/health failed; start '$PREFIX/vaultorium serve --config $CONFIG' manually and inspect $STATE/manual.log"
  fi
  printf '\n'

  if ! run_doctor; then
    die "the final doctor failed; run '$PREFIX/vaultorium --config $CONFIG doctor' after fixing the checks above"
  fi

  STEP="configuring Claude Desktop"
  auto_connect

  if [ "$SKIP_SYSTEMD" = "1" ] && [ -n "$SERVER_PID" ]; then
    kill "$SERVER_PID" 2>/dev/null || true
    wait "$SERVER_PID" 2>/dev/null || true
    SERVER_PID=""
  fi

  STEP="checking for a newer release"
  local update_state_text=""
  start_spin "checking for updates"
  update_state_text="$(update_state)"
  stop_spin ok

  cat <<EOF

Vaultorium is installed.

  Config   : $CONFIG
  Token    : $(token_desc)
  OAuth    : $ETC/env (VAULTORIUM_OAUTH_PASSWORD)
  Vault    : $VAULT (alias: $ALIAS)
  Bind     : $BIND
  Public   : ${PUBLIC_URL:-not configured; use a tunnel or reverse proxy}
  Service  : systemctl status $SERVICE_NAME
  Logs     : journalctl -u $SERVICE_NAME -f
  Doctor   : $PREFIX/vaultorium --config $CONFIG doctor
  Source   : $INSTALLED_FROM
  Semantic : $(if [ "$SEMANTIC" = "1" ]; then echo enabled; else echo disabled; fi)
  Claude   : $CLAUDE_STATUS

Next steps:
  1. Put your Obsidian vault at $VAULT (or change it in $CONFIG).
  2. Terminate HTTPS in front of $BIND. Choose one:
       - Tailscale Funnel: tailscale funnel --bg ${BIND##*:}
       - Cloudflare Tunnel: cloudflared tunnel run --url http://127.0.0.1:${BIND##*:} vaultorium
       - Caddy/Nginx/Traefik on a VPS
     Then set server.public_url in the config to the HTTPS origin.
  3. Create a ChatGPT/Claude custom MCP connector with:
       URL: ${PUBLIC_URL:-https://<your-public-host>}/mcp
       Authentication: OAuth
  4. Restart after config changes: systemctl restart $SERVICE_NAME

Connect ChatGPT once the HTTPS origin is configured:
  "$PREFIX/vaultorium" --config "$CONFIG" connect chatgpt

Update   : $update_state_text

EOF
}

# ---- user mode ------------------------------------------------------------

run_user_mode() {
  log "mode: user (no root, no systemd)"

  acquire_binaries

  STEP="creating the config and state directories"
  mkdir -p -- "$ETC" "$STATE" "$STATE/models" "$STATE/index" ||
    die "could not create $ETC or $STATE; set VAULTORIUM_ETC and VAULTORIUM_STATE to writable directories"
  chmod 0700 -- "$ETC" "$STATE" "$STATE/models" "$STATE/index"

  STEP="preparing the vault"
  ensure_vault

  STEP="writing the config"
  init_config

  if [ "$VAULT_CREATED" = "1" ]; then
    printf '# Vaultorium Vault\n\nAdd Obsidian notes here, or point VAULTORIUM_VAULT at an existing vault.\n' \
      >"$VAULT/README.md"
  fi

  if [ -f "$ETC/env" ]; then
    log "keeping existing $ETC/env (upgrade)"
  else
    (umask 077 && printf 'RUST_LOG=info\n' >"$ETC/env")
    chmod 0600 "$ETC/env"
  fi

  if ! run_doctor; then
    die "doctor failed; fix the checks above, then rerun '$PREFIX/vaultorium --config $CONFIG doctor' or this installer"
  fi

  STEP="configuring Claude Desktop"
  auto_connect

  download_semantic_model

  STEP="checking for a newer release"
  local update_state_text=""
  start_spin "checking for updates"
  update_state_text="$(update_state)"
  stop_spin ok

  # A hint before the summary keeps the summary's final ChatGPT block and
  # update line at the very end. Quiet output is the summary alone.
  if [ "$QUIET" != 1 ]; then
    case ":$PATH:" in
      *":$PREFIX:"*) ;;
      *)
        # shellcheck disable=SC2016 # the $PATH must be copied literally
        printf 'Add %s to PATH, for example:\n  export PATH="%s:$PATH"\n\n' "$PREFIX" "$PREFIX"
        ;;
    esac
  fi

  cat <<EOF

Vaultorium is installed for ${USER:-your account}.

  Binaries : $PREFIX
  Config   : $CONFIG
  Token    : $(token_desc)
  Vault    : $VAULT (alias: $ALIAS)
  State    : $STATE
  Bind     : $BIND
  Public   : ${PUBLIC_URL:-not configured; Claude Desktop works without it}
  Source   : $INSTALLED_FROM
  Semantic : $(if [ "$SEMANTIC" = "1" ]; then echo enabled; else echo disabled; fi)
  Claude   : $CLAUDE_STATUS

Start the server:
  $PREFIX/vaultorium --config $CONFIG serve

Connect Claude Desktop, which writes its own client config and leaves other
entries alone:
  $PREFIX/vaultorium connect claude-desktop --write

Connect ChatGPT after adding a public HTTPS origin with --public-url:
  "$PREFIX/vaultorium" --config "$CONFIG" connect chatgpt

Update   : $update_state_text

EOF
}

if [ "$MODE" = "user" ]; then
  run_user_mode
else
  run_root_mode
fi
