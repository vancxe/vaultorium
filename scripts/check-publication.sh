#!/usr/bin/env bash
# Repository hygiene: no absolute user paths, machine hostnames, or
# secret-shaped strings in anything that would be published. Runs over
# tracked files plus untracked files that are not ignored.
set -euo pipefail
cd "$(dirname "$0")/.."

self="scripts/check-publication.sh"
files=$(git ls-files -co --exclude-standard | grep -v "^$self$" || true)
status=0

report() {
  local pattern=$1 label=$2
  local hits
  hits=$(printf '%s\n' "$files" | xargs -r grep -nIE -- "$pattern" 2>/dev/null |
    grep -v -e '^scripts/check-publication.sh:' -e 'harness = false' -e 'your-device\.your-tailnet\.ts\.net' || true)
  if [ -n "$hits" ]; then
    echo "hygiene gate: $label" >&2
    printf '%s\n' "$hits" >&2
    status=1
  fi
}

report '/root/|/Users/|C:\\\\Users\\\\' 'absolute user paths'
report '[A-Za-z0-9-]+\.ts\.net' 'machine hostname'
report 'sk-[A-Za-z0-9]{20,}|ghp_[A-Za-z0-9]{20,}|AKIA[0-9A-Z]{16}|aug_sk_|-----BEGIN [A-Z ]*PRIVATE KEY-----' 'secret-shaped string'

if [ "$status" -eq 0 ]; then
  echo "hygiene gate: clean ($(printf '%s\n' "$files" | wc -l | tr -d ' ') files)"
fi
exit "$status"
