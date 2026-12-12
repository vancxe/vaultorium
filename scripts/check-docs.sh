#!/usr/bin/env bash
# Documentation and code parity: the MCP tool surface documented in
# docs/tools.md must match the tool names declared in the shared types crate.
# Exits non-zero on drift so CI catches a renamed, added, or removed tool.
set -euo pipefail
cd "$(dirname "$0")/.."

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

sed -n 's/^ *pub const [A-Z_]*: &str = "\([a-z_]*\)";$/\1/p' \
  crates/vaultorium-types/src/lib.rs | sort -u >"$work/code.txt"

sed -n 's/^### `\([a-z_]*\)`$/\1/p' docs/tools.md | sort -u >"$work/docs.txt"

if ! diff -u "$work/docs.txt" "$work/code.txt"; then
  echo "docs/tools.md does not match the MCP tool surface in crates/vaultorium-types/src/lib.rs" >&2
  exit 1
fi

count=$(wc -l <"$work/code.txt" | tr -d ' ')
echo "tools: $count names match docs/tools.md"

# The runtime surface (`TOOLS`, printed by `vaultorium tools`) must enumerate
# exactly the declared names, resolved through the constants it references.
awk '
  /^ *pub const [A-Z_]+: &str = "[a-z_]+";$/ {
    name = $3; sub(":", "", name);
    value = $6; gsub(/[":;]/, "", value);
    ops[name] = value;
    next;
  }
  /^pub const TOOLS: &\[&str\] = &\[$/ { inside = 1; next }
  inside && /^\];$/ { inside = 0 }
  inside {
    n = split($0, parts, ", *");
    for (i = 1; i <= n; i++) {
      cell = parts[i];
      if (cell ~ /^ *ops::[A-Z_]+$/) {
        sub(/^ *ops::/, "", cell);
        print ops[cell];
      }
    }
  }
' crates/vaultorium-types/src/lib.rs | sort -u >"$work/runtime.txt"

if ! diff -u "$work/runtime.txt" "$work/code.txt"; then
  echo "TOOLS in crates/vaultorium-types/src/lib.rs does not match the declared tool names" >&2
  exit 1
fi
echo "runtime surface: $(wc -l <"$work/runtime.txt" | tr -d ' ') names"

# The two places that state the tool count must agree with the surface.
stated=$(grep -rhoE '\b[0-9]+ tools\b' README.md docs 2>/dev/null | sort -u || true)
if [ -n "$stated" ]; then
  while read -r value; do
    [ "${value%% *}" = "$count" ] || {
      echo "stale tool count in docs: '$value' (surface is $count)" >&2
      exit 1
    }
  done <<<"$stated"
  echo "tool count statements agree: $(tr '\n' ' ' <<<"$stated")"
fi
