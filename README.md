# spooky-rs

High-performance, modular Rust content engine built by [Spooky](https://spooky.sh) for compatibility with the [Ghost](https://ghost.org) publishing platform (Lexical, Koenig cards, GFM Markdown, HTML normalization/sanitization, canonical AST, and 3-way merge) — targeting native Rust, WebAssembly (`wasm32-simd128`), and mobile/desktop C/Swift FFI with **zero external dependencies** in the core content crates.

> *Spooky is an independent project and is not affiliated with or endorsed by the Ghost Foundation.*

## Benchmarks: Stock Ghost (Node.js) vs. `spooky-rs`

Measured head-to-head against Ghost's official upstream Node.js libraries on identical fixtures with V8 JIT warmup and pre-timing output parity assertions (median **p50**):

- **Hardware:** AMD EPYC 7313P 16-Core Processor (32 threads)
- **Runtimes:** Node.js `v24.22.1` · Rust `1.99.1` (`--release` / `wasm-release` + `simd128`)
- **Stock Ghost packages:** `@tryghost/kg-lexical-html-renderer@1.5.5`, `@tryghost/kg-default-nodes@2.4.1`, `@tryghost/kg-markdown-html-renderer@7.2.12`, `@tryghost/html-to-plaintext@1.0.18`, `@tryghost/kg-html-to-lexical@1.4.6`, `@tryghost/helpers@1.1.111`

| Workload | Stock Ghost (Node.js) | `spooky-rs` (WASM) | `spooky-rs` (Native) | WASM Speedup | Native Speedup |
| :--- | ---: | ---: | ---: | ---: | ---: |
| Lexical → HTML (30 official Ghost fixtures) | `38.89 ms` | `439.6 µs` | **`103.3 µs`** | **88.5x** | **376.6x** |
| Lexical → HTML (`kitchen-sink.json`) | `15.22 ms` | `162.3 µs` | **`41.1 µs`** | **93.8x** | **370.5x** |
| Lexical → HTML (2,000-word multi-card post) | `7.52 ms` | `339.2 µs` | **`106.1 µs`** | **22.2x** | **70.9x** |
| Markdown → HTML (2,000-word GFM post) | `2.14 ms` | `285.0 µs` | **`88.4 µs`** | **7.5x** | **24.2x** |
| HTML → Plaintext (2,000-word rendered HTML) | `1.48 ms` | `77.4 µs` | **`8.5 µs`** | **19.1x** | **174.1x** |
| HTML → Lexical import (80 blocks, exact 80/80 node parity) | `36.60 ms` | `283.5 µs` | **`38.8 µs`** | **129.1x** | **943.4x** |
| Full Publish Pipeline (Lexical → HTML + Plaintext + ReadTime) | `8.94 ms` | `475.6 µs` | **`117.6 µs`** | **18.8x** | **76.0x** |

**Reproduce locally in one command:**

```bash
./benchmarks/run.sh
```

> **Methodology:** Both Stock Ghost and `spooky-rs` (WASM SIMD128) run inside the exact same Node.js process (`benchmarks/bench-node.mjs`) over shared deterministic fixtures written to `benchmarks/generated/`, which the native Rust runner (`crates/spooky-core/examples/bench_vs_ghost.rs`) also reads directly. Every workload performs warmup iterations before sampling and verifies structural output parity (including exact 80/80 Lexical node count & block-type parity for HTML → Lexical).

## Workspace Architecture (10 Crates)

| Crate | Purpose | External Deps |
| :--- | :--- | :---: |
| [`spooky-simd`](crates/spooky-simd) | Cross-architecture SIMD (`wasm32::simd128`, `x86_64` SSE2, `aarch64` NEON, SWAR `u64` fallback) | **0** |
| [`spooky-json`](crates/spooky-json) | Arena JSON parser, 2-digit LUT `itoa` emitter, fast float parser | **0** |
| [`spooky-html`](crates/spooky-html) | HTML5 entities, linkedom normalizer, sandbox/caption sanitizers, search extraction, fused plaintext + reading time | **0** |
| [`spooky-markdown`](crates/spooky-markdown) | Zero-copy `Cow` GFM Markdown parser & streaming renderer (`render_markdown_into`) | **0** |
| [`spooky-koenig`](crates/spooky-koenig) | All 22 Ghost 6.80 Koenig cards (single-pass extraction, stack `srcset`, shared SVG `.rodata`) | **0** |
| [`spooky-lexical`](crates/spooky-lexical) | Arena-reusing Ghost Lexical renderer & `lexical_from_html` converter | **0** |
| [`spooky-core`](crates/spooky-core) | Canonical `SpookyDocument` AST, lossless `Lexical ↔ Document ↔ Markdown`, single-pass `render_post_bundle`, Myers 3-way merge | **0** |
| [`spooky-ffi`](crates/spooky-ffi) | Panic-safe C ABI (`spooky_ffi.h`) + Swift 6 wrapper (`SpookyCore.swift`) for iOS/macOS/Android | **0** |
| [`spooky-kernels`](crates/spooky-kernels) | Feature-gated server compute kernels: RFC 4180 CSV, safe ZIP/CRC-32, Zstd + Ghost dictionary, bcrypt | Feature-gated |
| [`spooky-wasm`](crates/spooky-wasm) | Compact `wasm-bindgen` facade (`~671 KiB` raw / `~274 KiB` gzipped with SIMD128) | `wasm-bindgen` |

## Per-Crate Native Micro-Benchmarks (`--release`)

| Crate | Operation | Throughput / Latency |
| :--- | :--- | ---: |
| `spooky-simd` | `find_byte (16 KiB)` | **32.1 GB/s** (`0.49 µs`) |
| `spooky-simd` | `find_json_str_special` | **21.9 GB/s** (`0.71 µs`) |
| `spooky-simd` | `count_utf8_chars (16 KiB)` | **26.7 GB/s** (`0.59 µs`) |
| `spooky-html` | `scan_spooky_directives` | **7.4 GB/s** (`2.96 µs`) |
| `spooky-core` | `serialize_lexical_document` | **1.75 GB/s** (`22.7 µs`) |
| `spooky-core` | `render_post_bundle (lexical)` | **345 MB/s** (`115.5 µs`) |
| `spooky-koenig` | `render_13_cards_batch` | **536 MB/s** (`6.0 µs`) |
| `spooky-kernels` | `csv parse_bytes (10k rows)` | **2.74 GB/s** (`353.5 µs`) |

## Quick Start

```bash
# Run the full test suite (release)
cargo test --workspace --release

# Run Stock Ghost (Node.js) vs spooky-rs (WASM & Native) head-to-head benchmarks
./benchmarks/run.sh

# Run per-crate Rust micro-benchmarks
cargo test --workspace --release -- --ignored --nocapture --test-threads=1

# Verify zero external dependencies in mobile FFI
cargo tree -p spooky-ffi

# Build SIMD128 WebAssembly bundle (requires wasm32-unknown-unknown + wasm-bindgen-cli)
bash scripts/build-wasm.sh

# Build Apple XCFramework (macOS + Xcode required)
bash scripts/build-apple-xcframework.sh
```

## License

Licensed under the [MIT License](LICENSE).
