#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
FFI_DIR="$ROOT/crates/spooky-ffi"
HEADERS="$FFI_DIR/include"
OUT_XCF="$FFI_DIR/swift/SpookyCore.xcframework"

if [[ "$(uname -s)" != "Darwin" ]]; then
  echo "error: build-apple-xcframework.sh requires macOS with Xcode / xcodebuild" >&2
  exit 1
fi

TARGETS=(
  "aarch64-apple-ios"
  "aarch64-apple-ios-sim"
  "aarch64-apple-darwin"
)

for target in "${TARGETS[@]}"; do
  echo "==> Building spooky-ffi for $target (release)"
  cargo build \
    --manifest-path "$ROOT/Cargo.toml" \
    -p spooky-ffi \
    --target "$target" \
    --release
done

rm -rf "$OUT_XCF"

xcodebuild -create-xcframework \
  -library "$ROOT/target/aarch64-apple-ios/release/libspooky_ffi.a" -headers "$HEADERS" \
  -library "$ROOT/target/aarch64-apple-ios-sim/release/libspooky_ffi.a" -headers "$HEADERS" \
  -library "$ROOT/target/aarch64-apple-darwin/release/libspooky_ffi.a" -headers "$HEADERS" \
  -output "$OUT_XCF"

echo "==> Built $OUT_XCF"
ls -lh "$OUT_XCF"
