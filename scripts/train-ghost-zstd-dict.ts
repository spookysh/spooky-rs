#!/usr/bin/env bun
/**
 * Deterministic, domain-agnostic Ghost 6.x Schema Zstandard Dictionary trainer.
 *
 * Generates `crates/spooky-kernels/src/ghost_zstd.dict` (16 KiB) strictly from
 * standardized Ghost Lexical JSON, Koenig HTML card markup, Mobiledoc v0.3,
 * and newsletter email CSS/HTML structural tokens with neutral placeholder prose.
 *
 * Zero tenant content, zero Spooky-specific marketing copy, zero PII — safe and
 * effective across every site in any language or topic.
 */
import { Effect } from "effect"
import { execFileSync } from "node:child_process"
import fs from "node:fs/promises"
import os from "node:os"
import path from "node:path"

const REPO_ROOT = path.resolve(import.meta.dir, "..")
const OUT_DICT = path.join(REPO_ROOT, "crates", "spooky-kernels", "src", "ghost_zstd.dict")
const MAX_DICT_BYTES = 16_384

const NEUTRAL_EN = [
  "Morning light filtered through the tall cedar trees along the ridge trail as we packed the stove and boiled water for coffee.",
  "A good sourdough loaf depends less on fancy equipment and more on fermentation temperature, hydration balance, and patient folding.",
  "When photographing overcast coastal landscapes, exposing slightly for the highlights preserves subtle cloud texture across the horizon.",
  "Acoustic guitars built with sitka spruce tops tend to open up over years of steady playing, warming the midrange harmonics.",
  "Urban rail timetables rely on conservative recovery buffers at major transfer junctions so minor delays do not cascade across lines.",
  "Planting native perennials along sunny garden borders reduces summer irrigation needs while supporting pollinators throughout autumn.",
  "Short essays often work best when the opening sentence states a clear observation and every subsequent paragraph tests its limits.",
  "Quarterly financial statements separate operating cash flow from one-time capital expenditures to clarify underlying unit economics.",
  "Modern browser rendering pipelines split layout, paint, and compositing into distinct stages to maintain smooth frame pacing.",
  "Hand-pulled noodles require resting the dough long enough for the gluten network to relax before stretching into even strands."
] as const

const NEUTRAL_JA = [
  "朝の光が杉木立のあいだから差し込み、山小屋のテーブルでお湯を沸かす音だけが静かに響いていた。",
  "自家製パンの仕上がりは高価な機材よりも、発酵温度の管理と加水率のバランス、そして丁寧な折り込み作業に左右される。",
  "曇り空の海辺を撮影するときは、ハイライト側に少し余裕を持たせて露出を決めると雲の階調が自然に残る。",
  "都市鉄道のダイヤ設計では主要乗換駅に数分の余裕時分を組み込むことで、小さな遅延が全線へ波及するのを防いでいる。",
  "短いエッセイほど冒頭の一文で具体的な観察を提示し、その後の段落で少しずつ視点を広げていく構成が読みやすい。",
  "四半期決算の読み方では、営業キャッシュフローと一時的な設備投資を切り分けて事業本来の収益力を見極めることが大切だ。"
] as const

const LANGS = ["javascript", "typescript", "python", "rust", "bash", "json", "yaml", "html", "css", "sql"] as const
const CARD_WIDTHS = ["regular", "wide", "full"] as const
const CALLOUT_COLORS = ["grey", "white", "blue", "green", "yellow", "red", "pink", "purple", "accent"] as const

const buildCorpus = (): ReadonlyArray<{ readonly ext: string; readonly content: string }> => {
  const samples: Array<{ ext: string; content: string }> = []

  // 1. Standardized Ghost 6.x Lexical JSON documents covering all core nodes & Koenig cards
  for (let i = 0; i < 60; i++) {
    const isJa = i % 3 === 2
    const pool = isJa ? NEUTRAL_JA : NEUTRAL_EN
    const children: Array<Record<string, unknown>> = []

    for (let p = 0; p < 5 + (i % 6); p++) {
      if (p === 1 || p === 4) {
        children.push({
          type: "heading",
          tag: p === 1 ? "h2" : "h3",
          direction: "ltr",
          format: "",
          indent: 0,
          version: 1,
          children: [
            {
              type: "extended-text",
              text: pool[(i + p) % pool.length]!.slice(0, 38),
              detail: 0,
              format: 0,
              mode: "normal",
              style: "",
              version: 1
            }
          ]
        })
      }

      children.push({
        type: "paragraph",
        direction: "ltr",
        format: "",
        indent: 0,
        version: 1,
        children: [
          { type: "extended-text", text: pool[(i + p) % pool.length]!, detail: 0, format: 0, mode: "normal", style: "", version: 1 },
          { type: "extended-text", text: " ", detail: 0, format: 0, mode: "normal", style: "", version: 1 },
          { type: "extended-text", text: isJa ? "重要なポイント" : "key detail", detail: 0, format: 1, mode: "normal", style: "", version: 1 },
          {
            type: "link",
            url: `https://example.org/articles/topic-${i}-${p}/`,
            rel: null,
            target: null,
            title: null,
            direction: "ltr",
            format: "",
            indent: 0,
            version: 1,
            children: [
              { type: "extended-text", text: isJa ? "詳細を見る" : "read more", detail: 0, format: 0, mode: "normal", style: "", version: 1 }
            ]
          }
        ]
      })

      if (p === 2) {
        children.push({
          type: "list",
          listType: i % 2 === 0 ? "bullet" : "number",
          start: 1,
          tag: i % 2 === 0 ? "ul" : "ol",
          direction: "ltr",
          format: "",
          indent: 0,
          version: 1,
          children: [0, 1, 2].map((v) => ({
            type: "listitem",
            value: v + 1,
            direction: "ltr",
            format: "",
            indent: 0,
            version: 1,
            children: [
              { type: "extended-text", text: pool[(i + v) % pool.length]!, detail: 0, format: 0, mode: "normal", style: "", version: 1 }
            ]
          }))
        })
      }

      if (p === 3) {
        const cardMod = i % 7
        if (cardMod === 0) {
          children.push({
            type: "image",
            version: 1,
            src: `__GHOST_URL__/content/images/2026/0${(i % 9) + 1}/photo-${i}.jpg`,
            width: 1600,
            height: 1067,
            title: "",
            alt: "Photo description",
            caption: "<p>Caption text</p>",
            cardWidth: CARD_WIDTHS[i % CARD_WIDTHS.length],
            href: ""
          })
        } else if (cardMod === 1) {
          children.push({
            type: "callout",
            version: 1,
            calloutText: pool[i % pool.length]!,
            calloutEmoji: "💡",
            backgroundColor: CALLOUT_COLORS[i % CALLOUT_COLORS.length]
          })
        } else if (cardMod === 2) {
          children.push({
            type: "bookmark",
            version: 1,
            url: `https://example.com/resource-${i}`,
            metadata: {
              title: "Reference Page",
              description: pool[i % pool.length]!,
              author: "Author Name",
              publisher: "Publication",
              thumbnail: "__GHOST_URL__/content/images/thumb.png",
              icon: "__GHOST_URL__/favicon.ico"
            },
            caption: ""
          })
        } else if (cardMod === 3) {
          children.push({
            type: "codeblock",
            version: 1,
            code: "function compute(items) {\n  return items.filter(Boolean).map((x) => x.trim());\n}",
            language: LANGS[i % LANGS.length],
            caption: ""
          })
        } else if (cardMod === 4) {
          children.push({
            type: "toggle",
            version: 1,
            heading: "Additional notes",
            content: `<p>${pool[i % pool.length]}</p>`
          })
        } else if (cardMod === 5) {
          children.push({
            type: "button",
            version: 1,
            buttonText: "Subscribe",
            buttonUrl: "#/portal/signup",
            alignment: "center"
          })
        } else {
          children.push({ type: "paywall", version: 1 })
        }
      }
    }

    samples.push({
      ext: "json",
      content: JSON.stringify({
        root: { type: "root", direction: "ltr", format: "", indent: 0, version: 1, children }
      })
    })
  }

  // 2. Standardized Koenig HTML + GFM Tables + Newsletter Email HTML/CSS boilerplate
  for (let i = 0; i < 40; i++) {
    const isJa = i % 3 === 2
    const pool = isJa ? NEUTRAL_JA : NEUTRAL_EN
    const bodyHtml = [
      `<p>${pool[i % pool.length]}</p>`,
      `<h2 id="section-${i}">${isJa ? "背景と要点" : "Context and details"}</h2>`,
      `<p>${pool[(i + 1) % pool.length]} <a href="https://example.org/ref-${i}" target="_blank" rel="noopener noreferrer">${isJa ? "参考リンク" : "reference link"}</a>.</p>`,
      `<ul><li><strong>${isJa ? "手順1" : "First"}:</strong> ${pool[(i + 2) % pool.length]}</li><li><strong>${isJa ? "手順2" : "Second"}:</strong> ${pool[(i + 3) % pool.length]}</li></ul>`,
      `<!--kg-card-begin: html--><table><thead><tr><th style="text-align:left">Item</th><th style="text-align:right">Value</th></tr></thead><tbody><tr><td style="text-align:left"><strong>Row A</strong></td><td style="text-align:right">120</td></tr><tr><td style="text-align:left">Row B</td><td style="text-align:right">240</td></tr></tbody></table><!--kg-card-end: html-->`,
      `<figure class="kg-card kg-image-card kg-width-wide"><img src="__GHOST_URL__/content/images/2026/05/img-${i}.webp" class="kg-image" alt="Sample" loading="lazy" width="1600" height="900"><figcaption>${pool[(i + 4) % pool.length]}</figcaption></figure>`,
      `<pre><code class="language-${LANGS[i % LANGS.length]}">const value = items.map((x) => x.id).join(", ");</code></pre>`,
      `<blockquote><p>${pool[(i + 5) % pool.length]}</p></blockquote>`,
      `<!--members-only--><p>${pool[(i + 6) % pool.length]}</p>`
    ].join("\n")
    samples.push({ ext: "html", content: bodyHtml })

    if (i < 20) {
      samples.push({
        ext: "html",
        content: `<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1.0"><title>Issue #${i}</title><style>body{margin:0;padding:0;background:#ffffff;color:#15171a;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI",Roboto,Helvetica,Arial,sans-serif;line-height:1.65}table{border-collapse:collapse;width:100%}th,td{padding:8px 12px;border:1px solid #e5e7eb}a{color:#15171a;text-decoration:underline}.wrapper{max-width:600px;margin:0 auto;padding:32px 24px}.footer{margin-top:32px;padding-top:20px;border-top:1px solid #e5e7eb;font-size:12px;color:#6b7280;text-align:center}</style></head><body><table role="presentation" cellpadding="0" cellspacing="0" width="100%"><tr><td align="center"><div class="wrapper">${bodyHtml}<div class="footer">You received this newsletter because you subscribed. <a href="__GHOST_URL__/unsubscribe/">Unsubscribe</a></div></div></td></tr></table></body></html>`
      })
    }
  }

  // 3. Standardized Mobiledoc v0.3 structural samples
  for (let i = 0; i < 10; i++) {
    samples.push({
      ext: "json",
      content: JSON.stringify({
        version: "0.3.1",
        atoms: [],
        cards: [
          ["image", { src: `__GHOST_URL__/content/images/pic-${i}.jpg`, width: 1200, height: 800 }],
          ["hr", {}]
        ],
        markups: [["strong"], ["em"], ["a", ["href", `https://example.org/p-${i}`]]],
        sections: [
          [1, "p", [[0, [], 0, NEUTRAL_EN[i % NEUTRAL_EN.length]]]],
          [10, 0],
          [1, "h2", [[0, [], 0, "Heading"]]],
          [10, 1]
        ]
      })
    })
  }

  return samples
}

const program = Effect.gen(function*() {
  const tmpDir = yield* Effect.tryPromise({
    try: () => fs.mkdtemp(path.join(os.tmpdir(), "ghost-zstd-dict-")),
    catch: (e) => new Error(`mkdtemp failed: ${String(e)}`)
  })

  try {
    const samples = buildCorpus()
    const filePaths: string[] = []
    for (let i = 0; i < samples.length; i++) {
      const s = samples[i]!
      const p = path.join(tmpDir, `sample_${String(i).padStart(4, "0")}.${s.ext}`)
      yield* Effect.tryPromise({
        try: () => fs.writeFile(p, s.content, "utf8"),
        catch: (e) => new Error(`writeFile failed: ${String(e)}`)
      })
      filePaths.push(p)
    }

    yield* Effect.try({
      try: () =>
        execFileSync("zstd", ["--train", ...filePaths, `--maxdict=${MAX_DICT_BYTES}`, "-o", OUT_DICT, "-f"], {
          stdio: "pipe"
        }),
      catch: (e) => new Error(`zstd --train failed: ${String(e)}`)
    })

    const stat = yield* Effect.tryPromise({
      try: () => fs.stat(OUT_DICT),
      catch: (e) => new Error(`stat failed: ${String(e)}`)
    })
    console.log(`Trained standardized Ghost schema dictionary: ${OUT_DICT} (${stat.size} bytes from ${samples.length} samples)`)
  } finally {
    yield* Effect.tryPromise({
      try: () => fs.rm(tmpDir, { recursive: true, force: true }),
      catch: () => undefined
    }).pipe(Effect.catch(() => Effect.void))
  }
})

Effect.runPromise(program).catch((err) => {
  console.error(err)
  process.exit(1)
})
