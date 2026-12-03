// Deterministic shared benchmark corpus generator.
// Writes identical fixture files to `benchmarks/generated/` so Stock Ghost (Node.js),
// spooky-rs (WASM), and spooky-rs (Native Rust) benchmark the exact same bytes.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(__dirname, "..");
const FIXTURES_DIR = path.join(REPO_ROOT, "fixtures", "lexical");
const OUT_DIR = path.join(__dirname, "generated");

export const SITE_URL = "https://example.com";

function build2000WordMarkdown() {
  const sections = [];
  sections.push("# Scaling Modern Ghost Sites to Sub-Millisecond Rendering\n");
  sections.push(
    "Independent publishers need fast, predictable tools that stay out of their way. " +
      "This benchmark essay models a realistic 2,000-word long-form article with **bold emphasis**, " +
      "*italic phrasing*, `inline code`, [external links](https://example.com/guide), " +
      "blockquotes, lists, tables, and fenced code snippets.\n"
  );

  for (let i = 1; i <= 18; i++) {
    sections.push(`## Section ${i}: Editorial Architecture & Performance\n`);
    sections.push(
      `Publishing platforms frequently spend tens of milliseconds parsing JSON documents, ` +
        `building virtual DOM trees, and escaping HTML entities on every save or render cycle. ` +
        `In section ${i}, we measure how a **zero-copy streaming renderer** handles structured ` +
        `prose, *nested formatting*, and links like [Read benchmark #${i}](https://example.com/posts/section-${i}) ` +
        `without allocating intermediate DOM nodes. Even when an article mixes quotes, lists, ` +
        `and rich media embeds, predictable linear-time scanning keeps tail latency flat under heavy editorial workloads.\n`
    );
    sections.push(
      `> "Fast software feels respectful of a writer's attention — saving a draft or publishing a ` +
        `newsletter should happen instantaneously, not after a spinner." — Editorial Notes #${i}\n`
    );
    sections.push(
      `- Linear-time UTF-8 & HTML entity scanning for section ${i}\n` +
        `- Zero-allocation attribute escaping with \`&amp;\`, \`&lt;\`, and \`"quotes"\`\n` +
        `- Full compatibility with [Ghost Lexical & Koenig cards](https://example.com/cards/${i})\n`
    );
    if (i % 3 === 0) {
      sections.push(
        "```rust\n" +
          `pub fn render_section_${i}(input: &str, out: &mut String) {\n` +
          `    out.push_str("<section>");\n` +
          `    out.push_str(input);\n` +
          `    out.push_str("</section>");\n` +
          "}\n" +
          "```\n"
      );
    }
    if (i % 6 === 0) {
      sections.push(
        `| Metric | Baseline | Optimized |\n` +
          `| :--- | ---: | ---: |\n` +
          `| Parse latency #${i} | 12.4 ms | 0.14 ms |\n` +
          `| Memory allocations #${i} | 4,200 | 12 |\n`
      );
    }
  }
  return sections.join("\n");
}

function build2000WordLexical() {
  const children = [
    {
      type: "extended-heading",
      version: 1,
      tag: "h1",
      direction: "ltr",
      format: "",
      indent: 0,
      children: [
        {
          type: "extended-text",
          version: 1,
          text: "Scaling Modern Ghost Sites to Sub-Millisecond Rendering",
          format: 0,
          style: "",
          mode: "normal",
          detail: 0,
        },
      ],
    },
  ];

  for (let i = 1; i <= 18; i++) {
    children.push({
      type: "extended-heading",
      version: 1,
      tag: "h2",
      direction: "ltr",
      format: "",
      indent: 0,
      children: [
        {
          type: "extended-text",
          version: 1,
          text: `Section ${i}: Editorial Architecture & Performance`,
          format: 0,
          style: "",
          mode: "normal",
          detail: 0,
        },
      ],
    });
    children.push({
      type: "paragraph",
      version: 1,
      direction: "ltr",
      format: "",
      indent: 0,
      children: [
        {
          type: "extended-text",
          version: 1,
          text: `Publishing platforms frequently spend tens of milliseconds parsing JSON documents, building virtual DOM trees, and escaping HTML entities on every save or render cycle. In section ${i}, we measure how a `,
          format: 0,
          style: "",
          mode: "normal",
          detail: 0,
        },
        {
          type: "extended-text",
          version: 1,
          text: "zero-copy streaming renderer",
          format: 1,
          style: "",
          mode: "normal",
          detail: 0,
        },
        {
          type: "extended-text",
          version: 1,
          text: " handles structured prose, ",
          format: 0,
          style: "",
          mode: "normal",
          detail: 0,
        },
        {
          type: "extended-text",
          version: 1,
          text: "nested formatting",
          format: 2,
          style: "",
          mode: "normal",
          detail: 0,
        },
        {
          type: "extended-text",
          version: 1,
          text: ", and links like ",
          format: 0,
          style: "",
          mode: "normal",
          detail: 0,
        },
        {
          type: "link",
          version: 1,
          url: `https://example.com/posts/section-${i}`,
          rel: null,
          target: null,
          title: null,
          direction: "ltr",
          format: "",
          indent: 0,
          children: [
            {
              type: "extended-text",
              version: 1,
              text: `Read benchmark #${i}`,
              format: 0,
              style: "",
              mode: "normal",
              detail: 0,
            },
          ],
        },
        {
          type: "extended-text",
          version: 1,
          text: " without allocating intermediate DOM nodes. Even when an article mixes quotes, lists, and rich media embeds, predictable linear-time scanning keeps tail latency flat under heavy editorial workloads.",
          format: 0,
          style: "",
          mode: "normal",
          detail: 0,
        },
      ],
    });
    children.push({
      type: "extended-quote",
      version: 1,
      direction: "ltr",
      format: "",
      indent: 0,
      children: [
        {
          type: "extended-text",
          version: 1,
          text: `Fast software feels respectful of a writer's attention — saving a draft or publishing a newsletter should happen instantaneously. (Editorial Note #${i})`,
          format: 0,
          style: "",
          mode: "normal",
          detail: 0,
        },
      ],
    });
    children.push({
      type: "list",
      version: 1,
      listType: "bullet",
      start: 1,
      tag: "ul",
      direction: "ltr",
      format: "",
      indent: 0,
      children: [
        {
          type: "listitem",
          version: 1,
          value: 1,
          direction: "ltr",
          format: "",
          indent: 0,
          children: [
            {
              type: "extended-text",
              version: 1,
              text: `Linear-time UTF-8 & HTML entity scanning for section ${i}`,
              format: 0,
              style: "",
              mode: "normal",
              detail: 0,
            },
          ],
        },
        {
          type: "listitem",
          version: 1,
          value: 2,
          direction: "ltr",
          format: "",
          indent: 0,
          children: [
            {
              type: "extended-text",
              version: 1,
              text: `Zero-allocation attribute escaping & card rendering for section ${i}`,
              format: 0,
              style: "",
              mode: "normal",
              detail: 0,
            },
          ],
        },
      ],
    });

    if (i % 3 === 0) {
      children.push({
        type: "callout",
        version: 1,
        calloutText: `<p>Key takeaway #${i}: Single-pass rendering eliminates redundant JSON parses &amp; DOM allocations.</p>`,
        calloutEmoji: "⚡",
        backgroundColor: "grey",
      });
    }
    if (i % 4 === 0) {
      children.push({
        type: "image",
        version: 1,
        src: `https://example.com/content/images/2026/chart-${i}.jpg`,
        width: 1600,
        height: 900,
        alt: `Benchmark chart ${i}`,
        title: "",
        caption: `<p>Figure ${i}: Median latency comparison across runtimes.</p>`,
        cardWidth: "wide",
        href: "",
      });
    }
    if (i % 6 === 0) {
      children.push({
        type: "codeblock",
        version: 1,
        code: `pub fn render_section_${i}(input: &str, out: &mut String) {\n    out.push_str(input);\n}`,
        language: "rust",
        caption: `Listing ${i}: Streaming output writer`,
      });
    }
  }

  return JSON.stringify({
    root: {
      children,
      direction: "ltr",
      format: "",
      indent: 0,
      type: "root",
      version: 1,
    },
  });
}

export function generateCorpus() {
  fs.mkdirSync(OUT_DIR, { recursive: true });

  const fixtureFiles = fs
    .readdirSync(FIXTURES_DIR)
    .filter((f) => f.endsWith(".json"))
    .sort();

  const allFixtures = fixtureFiles.map((file) => {
    const raw = JSON.parse(fs.readFileSync(path.join(FIXTURES_DIR, file), "utf8"));
    return {
      name: raw.name ?? file.replace(/\.json$/, ""),
      lexical: JSON.stringify(raw.lexical),
    };
  });

  const kitchenSink = allFixtures.find((f) => f.name === "kitchen-sink")?.lexical;
  if (!kitchenSink) throw new Error("Missing fixtures/lexical/kitchen-sink.json");

  const longPostLexical = build2000WordLexical();
  const longPostMarkdown = build2000WordMarkdown();

  fs.writeFileSync(path.join(OUT_DIR, "all-fixtures.json"), JSON.stringify(allFixtures));
  fs.writeFileSync(path.join(OUT_DIR, "kitchen-sink.json"), kitchenSink);
  fs.writeFileSync(path.join(OUT_DIR, "long-post-lexical.json"), longPostLexical);
  fs.writeFileSync(path.join(OUT_DIR, "long-post.md"), longPostMarkdown);

  return {
    outDir: OUT_DIR,
    allFixtures,
    kitchenSink,
    longPostLexical,
    longPostMarkdown,
  };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const c = generateCorpus();
  console.log(
    `Generated corpus in ${c.outDir}: ${c.allFixtures.length} fixtures, ` +
      `kitchen-sink=${c.kitchenSink.length}B, long-lexical=${c.longPostLexical.length}B, ` +
      `long-md=${c.longPostMarkdown.length}B`
  );
}
