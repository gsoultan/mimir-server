#!/usr/bin/env bash
# Builds the browser runtime (rust/crates/mimir-wasm), which answers with
# models on people's own devices, into a folder of the built web UI:
#
#   ./scripts/wasm.sh web/dist/wasm
#
# It writes mimir-<hash>.wasm, with a gzipped copy the server sends to
# browsers that take it, and runtime.json naming it. The name changes with
# the contents, so browsers keep it for good. It needs Rust, and fetches
# Rust's WebAssembly target the first time.
set -euo pipefail

out=${1:?usage: wasm.sh <folder>}
cd "$(dirname "$0")/.."
mkdir -p "$out"
rm -f "$out"/mimir-*.wasm "$out"/mimir-*.wasm.gz "$out"/runtime.json

target=wasm32-unknown-unknown
if command -v rustup >/dev/null && ! rustup target list --installed | grep -qx "$target"; then
	rustup target add "$target"
fi
# Every browser since 2023 has WebAssembly's vector instructions.
(cd rust && RUSTFLAGS="-C target-feature=+simd128" \
	cargo build --release --locked -p mimir-wasm --target "$target")
built="${CARGO_TARGET_DIR:-rust/target}/$target/release/mimir_wasm.wasm"

hash() { { sha256sum "$1" 2>/dev/null || shasum -a 256 "$1"; } | cut -c1-12; }
bytes() { wc -c < "$1" | tr -d ' '; }
wasm="mimir-$(hash "$built").wasm"
cp "$built" "$out/$wasm"
chmod 644 "$out/$wasm"
gzip -9 -k "$out/$wasm"
printf '{"wasm":"%s","bytes":%d}\n' "$wasm" "$(bytes "$out/$wasm.gz")" > "$out/runtime.json"
echo "wasm: $out/$wasm ($(($(bytes "$out/$wasm.gz") / 1024)) KB gzipped)"
