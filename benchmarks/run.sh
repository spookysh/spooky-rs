#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

echo "==> 1/4 Building spooky-wasm (wasm32-unknown-unknown + simd128)..."
bash "$ROOT/scripts/build-wasm.sh" "$ROOT/dist/wasm" >/dev/null

if [[ ! -d "$ROOT/benchmarks/node_modules" ]]; then
  echo "==> 2/4 Installing official @tryghost/* packages in benchmarks/..."
  (cd "$ROOT/benchmarks" && npm install --no-audit --no-fund >/dev/null)
else
  echo "==> 2/4 Using installed @tryghost/* packages in benchmarks/node_modules"
fi

echo "==> 3/4 Running Stock Ghost (Node.js) vs spooky-rs (WASM SIMD128)..."
NODE_JSON="$ROOT/benchmarks/generated/node-results.json"
mkdir -p "$ROOT/benchmarks/generated"
node "$ROOT/benchmarks/bench-node.mjs" --json > "$NODE_JSON"

echo "==> 4/4 Running spooky-rs (Native Rust --release) on identical corpus..."
RUST_JSON="$ROOT/benchmarks/generated/rust-results.json"
cargo run --manifest-path "$ROOT/Cargo.toml" --release --example bench_vs_ghost -p spooky-core --quiet > "$RUST_JSON"

node --input-type=module -e '
import fs from "node:fs";
import os from "node:os";

const nodeData = JSON.parse(fs.readFileSync(process.argv[1], "utf8"));
const rustData = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));

const fmtMs = (ms) => (ms < 1 ? `${(ms * 1000).toFixed(1)} µs` : `${ms.toFixed(2)} ms`);
const fmtX = (x) => `**${x.toFixed(1)}x**`;

console.log("\n### Stock Ghost (Node.js) vs. `spooky-rs` (Median p50)\n");
console.log(`- **Hardware:** ${os.cpus()[0]?.model ?? "unknown"} (${os.cpus().length} threads)`);
console.log(`- **Node.js:** ${nodeData.runtime}`);
console.log(`- **Ghost packages:** \`kg-lexical-html-renderer@${nodeData.packages["@tryghost/kg-lexical-html-renderer"]}\`, \`kg-default-nodes@${nodeData.packages["@tryghost/kg-default-nodes"]}\`, \`kg-markdown-html-renderer@${nodeData.packages["@tryghost/kg-markdown-html-renderer"]}\`, \`html-to-plaintext@${nodeData.packages["@tryghost/html-to-plaintext"]}\`, \`kg-html-to-lexical@${nodeData.packages["@tryghost/kg-html-to-lexical"]}\`\n`);

console.log("| Workload | Stock Ghost (Node.js) | `spooky-rs` (WASM) | `spooky-rs` (Native) | WASM Speedup | Native Speedup |");
console.log("| :--- | ---: | ---: | ---: | ---: | ---: |");

for (const r of nodeData.results) {
  const nat = rustData[r.id];
  const wasmX = r.ghost.p50Ms / r.wasm.p50Ms;
  const natX = r.ghost.p50Ms / nat.p50Ms;
  console.log(
    `| ${r.label} | ${fmtMs(r.ghost.p50Ms)} | ${fmtMs(r.wasm.p50Ms)} | ${fmtMs(nat.p50Ms)} | ${fmtX(wasmX)} | ${fmtX(natX)} |`
  );
}
console.log("");
' "$NODE_JSON" "$RUST_JSON"
