#!/usr/bin/env bash
set -euo pipefail

# Download the optional Model2Vec semantic model. The default is a per-user
# state path, not a machine-specific absolute path.
DEST="${1:-${VAULTORIUM_MODEL_DIR:-${XDG_DATA_HOME:-$HOME/.local/share}/vaultorium/models/potion-base-8M}}"
BASE="https://huggingface.co/minishlab/potion-base-8M"
mkdir -p "$DEST"

fetch() {
  local name="$1"
  if [[ -s "$DEST/$name" ]]; then
    echo "exists: $DEST/$name"
    return
  fi
  echo "download: $name"
  curl -fL --retry 3 --retry-delay 2 "$BASE/raw/main/$name" -o "$DEST/$name"
}

fetch config.json
fetch tokenizer.json
if [[ ! -s "$DEST/model.safetensors" ]]; then
  echo "download: model.safetensors"
  curl -fL --retry 3 --retry-delay 2 "$BASE/resolve/main/model.safetensors" -o "$DEST/model.safetensors"
else
  echo "exists: $DEST/model.safetensors"
fi

verify() {
  local name="$1" expected="$2" actual
  actual="$(sha256sum "$DEST/$name" | awk '{print $1}')"
  if [[ "$actual" != "$expected" ]]; then
    echo "$name checksum mismatch: expected $expected, got $actual" >&2
    echo "Set the matching VAULTORIUM_MODEL_*_SHA256 variable if you intentionally use a different model." >&2
    exit 1
  fi
}

verify config.json "${VAULTORIUM_MODEL_CONFIG_SHA256:-2a6ac0e9aaa356a68a5688070db78fc3a464fefe85d2f06a1905ce3718687553}"
verify tokenizer.json "${VAULTORIUM_MODEL_TOKENIZER_SHA256:-e67e803f624fb4d67dea1c730d06e1067e1b14d830e2c2202569e3ef0f70bb50}"
verify model.safetensors "${VAULTORIUM_MODEL_SHA256:-f65d0f325faadc1e121c319e2faa41170d3fa07d8c89abd48ca5358d9a223de2}"

echo "model_ok=$DEST"
ls -lh "$DEST/config.json" "$DEST/tokenizer.json" "$DEST/model.safetensors"
echo "sha256=$(sha256sum "$DEST/model.safetensors" | awk '{print $1}')"
echo "license=MIT (minishlab/potion-base-8M)"
