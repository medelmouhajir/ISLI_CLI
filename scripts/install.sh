#!/usr/bin/env bash
set -euo pipefail
if ! command -v cargo >/dev/null 2>&1; then
  echo "Rust/Cargo not found. Install from https://rustup.rs first." >&2
  exit 1
fi
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cargo install --path "$ROOT/crates/isli-cli" --force
exec my-isli setup
