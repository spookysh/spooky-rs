// Benchmarks Stock Ghost (official @tryghost/* Node.js libraries) vs.
// spooky-rs (WASM SIMD128 running inside the exact same Node.js process).
//
// Usage: node benchmarks/bench-node.mjs [--json]

import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";
import { generateCorpus, SITE_URL } from "./corpus.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");
const WASM_DIR = path.join(REPO_ROOT, "dist", "wasm");

const require = createRequire(import.meta.url);
const { LexicalHTMLRenderer } = require("@tryghost/kg-lexical-html-renderer");
const { DEFAULT_NODES } = require("@tryghost/kg-default-nodes");
const { htmlToLexical } = require("@tryghost/kg-html-to-lexical");
const markdownRenderer = require("@tryghost/kg-markdown-html-renderer");
const htmlToPlaintext = require("@tryghost/html-to-plaintext");
const { readingTime } = require("@tryghost/helpers");

// Initialize spooky-rs WASM inside Node.js
const wasmJsUrl = new URL(`file://${path.join(WASM_DIR, "spooky_wasm.js")}`);
const wasmMod = await import(wasmJsUrl.href);
const wasmBytes = fs.readFileSync(path.join(WASM_DIR, "spooky_wasm_bg.wasm"));
wasmMod.initSync({ module: wasmBytes });

const lexicalRenderer = new LexicalHTMLRenderer({ nodes: DEFAULT_NODES });

const corpus = generateCorpus();
const { outDir, allFixtures, kitchenSink, longPostLexical, longPostMarkdown } = corpus;

// Render canonical HTML via Stock Ghost once and persist for exact HTML->Plaintext parity
const longPostHtml = await lexicalRenderer.render(longPostLexical, { siteUrl: SITE_URL });
fs.writeFileSync(path.join(outDir, "long-post.html"), longPostHtml);

// Semantic prose HTML (headings, paragraphs, blockquotes, lists, codeblocks) where BOTH
// Ghost (@tryghost/kg-html-to-lexical) and spooky-rs produce the exact same 80 Lexical nodes.
const semanticHtml = markdownRenderer
  .render(longPostMarkdown)
  .replace(/<table>[\s\S]*?<\/table>/g, "");
fs.writeFileSync(path.join(outDir, "long-post-semantic.html"), semanticHtml);

// --- Output parity sanity checks (before timing) ---
const wasmKitchen = wasmMod.render_lexical_full(kitchenSink, SITE_URL);
const ghostKitchen = await lexicalRenderer.render(kitchenSink, { siteUrl: SITE_URL });
if (wasmKitchen.length < 500 || ghostKitchen.length < 500) {
  throw new Error(`Sanity check failed on kitchen-sink: wasm=${wasmKitchen.length} ghost=${ghostKitchen.length}`);
}

const wasmLongHtml = wasmMod.render_lexical_full(longPostLexical, SITE_URL);
if (Math.abs(wasmLongHtml.length - longPostHtml.length) / longPostHtml.length > 0.15) {
  throw new Error(`Unexpected HTML length divergence: wasm=${wasmLongHtml.length} vs ghost=${longPostHtml.length}`);
}

const ghostMdHtml = markdownRenderer.render(longPostMarkdown);
const wasmMdHtml = wasmMod.render_markdown(longPostMarkdown);
if (wasmMdHtml.length < 1000 || ghostMdHtml.length < 1000) {
  throw new Error(`Sanity check failed on markdown: wasm=${wasmMdHtml.length} ghost=${ghostMdHtml.length}`);
}

const ghostPlain = htmlToPlaintext.excerpt(longPostHtml);
const wasmPlain = wasmMod.html_to_plaintext(longPostHtml);
if (wasmPlain.length < 1000 || ghostPlain.length < 1000) {
  throw new Error(`Sanity check failed on plaintext: wasm=${wasmPlain.length} ghost=${ghostPlain.length}`);
}

const ghostLexObj = htmlToLexical(semanticHtml);
const wasmLexObj = JSON.parse(wasmMod.lexical_from_html(semanticHtml));
if (
  ghostLexObj.root.children.length !== wasmLexObj.root.children.length ||
  ghostLexObj.root.children.length < 50
) {
  throw new Error(
    `HTML->Lexical node parity mismatch: ghost=${ghostLexObj.root.children.length} vs spooky=${wasmLexObj.root.children.length}`
  );
}

const ghostRt = readingTime({ html: longPostHtml });
const wasmRt = wasmMod.reading_minutes(wasmLongHtml, 0);
if (wasmRt < 1) {
  throw new Error("Sanity check failed on reading_minutes");
}

// --- Timing helper (async-safe, with V8 JIT warmup & percentiles) ---
async function bench(fn, { warmup, iters }) {
  let sink = 0;
  for (let i = 0; i < warmup; i++) {
    const r = await fn();
    sink += typeof r === "number" ? r : r.length;
  }
  const samples = new Float64Array(iters);
  for (let i = 0; i < iters; i++) {
    const t0 = performance.now();
    const r = await fn();
    samples[i] = performance.now() - t0;
    sink += typeof r === "number" ? r : r.length;
  }
  if (sink === -1) console.log(sink);
  const sorted = Float64Array.from(samples).sort();
  let sum = 0;
  for (let i = 0; i < sorted.length; i++) sum += sorted[i];
  const meanMs = sum / sorted.length;
  const p50Ms = sorted[Math.floor(sorted.length * 0.5)];
  const p95Ms = sorted[Math.floor(sorted.length * 0.95)];
  return { meanMs, p50Ms, p95Ms, opsPerSec: 1000 / p50Ms };
}

const workloads = [
  {
    id: "lexical_30_fixtures",
    label: "Lexical -> HTML (30 Ghost fixtures)",
    inputBytes: allFixtures.reduce((s, f) => s + Buffer.byteLength(f.lexical), 0),
    ghostCfg: { warmup: 3, iters: 15 },
    wasmCfg: { warmup: 20, iters: 150 },
    ghost: async () => {
      let n = 0;
      for (const f of allFixtures) {
        n += (await lexicalRenderer.render(f.lexical, { siteUrl: SITE_URL })).length;
      }
      return n;
    },
    wasm: () => {
      let n = 0;
      for (const f of allFixtures) {
        n += wasmMod.render_lexical_full(f.lexical, SITE_URL).length;
      }
      return n;
    },
  },
  {
    id: "lexical_kitchen_sink",
    label: "Lexical -> HTML (kitchen-sink.json)",
    inputBytes: Buffer.byteLength(kitchenSink),
    ghostCfg: { warmup: 10, iters: 60 },
    wasmCfg: { warmup: 50, iters: 400 },
    ghost: () => lexicalRenderer.render(kitchenSink, { siteUrl: SITE_URL }),
    wasm: () => wasmMod.render_lexical_full(kitchenSink, SITE_URL),
  },
  {
    id: "lexical_2k_post",
    label: "Lexical -> HTML (2,000-word post)",
    inputBytes: Buffer.byteLength(longPostLexical),
    ghostCfg: { warmup: 10, iters: 50 },
    wasmCfg: { warmup: 50, iters: 400 },
    ghost: () => lexicalRenderer.render(longPostLexical, { siteUrl: SITE_URL }),
    wasm: () => wasmMod.render_lexical_full(longPostLexical, SITE_URL),
  },
  {
    id: "markdown_2k_post",
    label: "Markdown -> HTML (2,000-word GFM)",
    inputBytes: Buffer.byteLength(longPostMarkdown),
    ghostCfg: { warmup: 20, iters: 150 },
    wasmCfg: { warmup: 50, iters: 400 },
    ghost: () => markdownRenderer.render(longPostMarkdown),
    wasm: () => wasmMod.render_markdown(longPostMarkdown),
  },
  {
    id: "html_to_plaintext_2k",
    label: "HTML -> Plaintext (2,000-word post)",
    inputBytes: Buffer.byteLength(longPostHtml),
    ghostCfg: { warmup: 20, iters: 150 },
    wasmCfg: { warmup: 80, iters: 500 },
    ghost: () => htmlToPlaintext.excerpt(longPostHtml),
    wasm: () => wasmMod.html_to_plaintext(longPostHtml),
  },
  {
    id: "html_to_lexical_2k",
    label: "HTML -> Lexical import (80 blocks, exact parity)",
    inputBytes: Buffer.byteLength(semanticHtml),
    ghostCfg: { warmup: 5, iters: 30 },
    wasmCfg: { warmup: 50, iters: 400 },
    ghost: () => JSON.stringify(htmlToLexical(semanticHtml)),
    wasm: () => wasmMod.lexical_from_html(semanticHtml),
  },
  {
    id: "full_publish_pipeline_2k",
    label: "Full Publish Pipeline (Lexical -> HTML + Plaintext + ReadTime)",
    inputBytes: Buffer.byteLength(longPostLexical),
    ghostCfg: { warmup: 10, iters: 40 },
    wasmCfg: { warmup: 50, iters: 300 },
    ghost: async () => {
      const html = await lexicalRenderer.render(longPostLexical, { siteUrl: SITE_URL });
      const plain = htmlToPlaintext.excerpt(html);
      const rt = readingTime({ html });
      return html.length + plain.length + rt.length;
    },
    wasm: () => {
      const html = wasmMod.render_lexical_full(longPostLexical, SITE_URL);
      const plain = wasmMod.html_to_plaintext(html);
      const rt = wasmMod.reading_minutes(html, 0);
      return html.length + plain.length + rt;
    },
  },
];

const results = [];
for (const w of workloads) {
  const ghost = await bench(w.ghost, w.ghostCfg);
  const wasm = await bench(w.wasm, w.wasmCfg);
  results.push({
    id: w.id,
    label: w.label,
    inputBytes: w.inputBytes,
    ghost,
    wasm,
  });
}

const pkgVer = (name) =>
  JSON.parse(fs.readFileSync(path.join(__dirname, "node_modules", name, "package.json"), "utf8")).version;

const payload = {
  runtime: `Node.js ${process.version}`,
  packages: {
    "@tryghost/kg-lexical-html-renderer": pkgVer("@tryghost/kg-lexical-html-renderer"),
    "@tryghost/kg-default-nodes": pkgVer("@tryghost/kg-default-nodes"),
    "@tryghost/kg-markdown-html-renderer": pkgVer("@tryghost/kg-markdown-html-renderer"),
    "@tryghost/html-to-plaintext": pkgVer("@tryghost/html-to-plaintext"),
    "@tryghost/kg-html-to-lexical": pkgVer("@tryghost/kg-html-to-lexical"),
    "@tryghost/helpers": pkgVer("@tryghost/helpers"),
  },
  parity: {
    ghostReadingTime: ghostRt,
    spookyReadingMinutes: wasmRt,
    ghostHtmlBytes: Buffer.byteLength(longPostHtml),
    spookyHtmlBytes: Buffer.byteLength(wasmLongHtml),
    htmlToLexicalNodes: wasmLexObj.root.children.length,
  },
  results,
};

if (process.argv.includes("--json")) {
  process.stdout.write(JSON.stringify(payload, null, 2) + "\n");
} else {
  console.log(`Runtime: ${payload.runtime}`);
  for (const r of results) {
    const x = r.ghost.p50Ms / r.wasm.p50Ms;
    console.log(
      `${r.label.padEnd(60)} Ghost=${r.ghost.p50Ms.toFixed(3)}ms  WASM=${r.wasm.p50Ms.toFixed(3)}ms  (${x.toFixed(1)}x)`
    );
  }
}
