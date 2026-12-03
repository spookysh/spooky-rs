#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$ROOT/dist/wasm}"

RUSTFLAGS="${RUSTFLAGS:+$RUSTFLAGS }-C target-feature=+simd128" \
cargo build \
  --manifest-path "$ROOT/Cargo.toml" \
  -p spooky-wasm \
  --target wasm32-unknown-unknown \
  --profile wasm-release

mkdir -p "$OUT"
rm -f "$OUT"/ghost_wasm* "$OUT"/spooky_wasm*

wasm-bindgen \
  "$ROOT/target/wasm32-unknown-unknown/wasm-release/spooky_wasm.wasm" \
  --target web \
  --out-dir "$OUT"

rm -f "$OUT/.gitignore"

WASM_OPT=""
if command -v wasm-opt >/dev/null 2>&1; then
  WASM_OPT="$(command -v wasm-opt)"
else
  for candidate in "$HOME"/.bun/install/cache/binaryen@*/bin/wasm-opt; do
    if [ -x "$candidate" ]; then
      WASM_OPT="$candidate"
      break
    fi
  done
fi

if [ -n "$WASM_OPT" ]; then
  "$WASM_OPT" -O3 --enable-simd --enable-bulk-memory --enable-nontrapping-float-to-int "$OUT/spooky_wasm_bg.wasm" -o "$OUT/spooky_wasm_bg.wasm"
fi

ls -lh "$OUT/spooky_wasm_bg.wasm"
gzip -c "$OUT/spooky_wasm_bg.wasm" | wc -c | awk '{printf "gzipped .wasm: %.2f KiB\n", $1/1024}'
