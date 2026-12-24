#!/bin/sh
# Release build without this machine's paths in the exe (panic messages and the debug link hold them otherwise).
#   sh tools/release.sh      -> target/public/release/smokesteel.exe, checked
set -e
cd "$(dirname "$0")/.."
here="$(cygpath -w "$PWD" 2>/dev/null || pwd)"
home="$(cygpath -w "${CARGO_HOME:-$HOME/.cargo}" 2>/dev/null || echo "${CARGO_HOME:-$HOME/.cargo}")"
sep="$(printf '\037')"
CARGO_ENCODED_RUSTFLAGS="--remap-path-prefix=$home=cargo${sep}--remap-path-prefix=$here=src${sep}-Clink-arg=/PDBALTPATH:smokesteel.pdb" \
  cargo build --release -p smokesteel_app --target-dir target/public
exe=target/public/release/smokesteel.exe
user="$(basename "$HOME")"
if grep -aqiE "[A-Z]:[\\/]+(Users|Workspace)[\\/]+|[\\/]Users[\\/]+$user" "$exe"; then
  echo "FAIL: $exe still holds local paths"; exit 1
fi
echo "ok: $exe holds no local paths"
