//! Pure, zero-I/O Rust content & domain engine for Spooky (`ghost-cf` / `spooky.sh`).
//!
//! Shared identically across:
//! - Cloudflare Workers WASM (`spooky-wasm`, `wasm32-unknown-unknown` + `+simd128`)
//! - Apple Native iOS / iPadOS / macOS (`spooky-ffi`, C ABI + Swift 6 package)
//! - Native Rust / Bun tests (`x86_64` / `aarch64`)

pub use spooky_html as html;
pub use spooky_json as json;
pub use spooky_koenig as koenig;
pub use spooky_lexical as lexical;
pub use spooky_markdown as markdown;
pub use spooky_simd as simd;

pub mod document;
pub mod lifecycle;

pub const SPOOKY_CORE_VERSION: &str = env!("CARGO_PKG_VERSION");

pub use document::{
    GalleryImage, InlineNode, ListItem, ListType, SpookyBlock, SpookyDocument, FORMAT_BOLD,
    FORMAT_CODE, FORMAT_ITALIC, FORMAT_STRIKETHROUGH, FORMAT_SUBSCRIPT, FORMAT_SUPERSCRIPT,
    FORMAT_UNDERLINE,
};
pub use lifecycle::{
    document_to_markdown, extract_media_urls, html_to_document, is_safe_url, markdown_to_document,
    merge_lexical_documents, parse_lexical_document, render_document_html, render_post_bundle,
    rewrite_document_urls, serialize_lexical_document, to_stored_url, MarkdownProjection,
    MergeConflict, MergeResult, MergeStatus, PostBundleInput, PreservedCard, RenderHtmlResult,
    RenderedPostBundle,
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::json::parse_json;
    use crate::lexical::render_lexical_full;

    fn sample_multi_card_lexical() -> &'static str {
        r##"{"root":{"children":[{"type":"extended-heading","version":1,"tag":"h1","direction":"ltr","format":"","indent":0,"children":[{"type":"extended-text","version":1,"text":"Hello Spooky","format":0,"style":"","mode":"normal","detail":0}]},{"type":"paragraph","version":1,"direction":"ltr","format":"","indent":0,"children":[{"type":"extended-text","version":1,"text":"Intro with ","format":0,"style":"","mode":"normal","detail":0},{"type":"extended-text","version":1,"text":"bold","format":1,"style":"","mode":"normal","detail":0},{"type":"extended-text","version":1,"text":" and ","format":0,"style":"","mode":"normal","detail":0},{"type":"link","version":1,"url":"https://example.com/docs","rel":"noopener","target":"_blank","title":"Docs","direction":"ltr","format":"","indent":0,"children":[{"type":"extended-text","version":1,"text":"docs link","format":2,"style":"","mode":"normal","detail":0}]}]},{"type":"callout","version":1,"calloutText":"Important edge note","calloutEmoji":"⚡","backgroundColor":"purple"},{"type":"bookmark","version":1,"url":"https://spooky.sh","metadata":{"title":"Spooky","description":"Ghost on Cloudflare","icon":"https://example.com/favicon.ico","thumbnail":"https://example.com/og.png"},"caption":"Official site"},{"type":"gallery","version":1,"images":[{"src":"https://example.com/img1.jpg","width":1200,"height":800,"alt":"One","fileName":"img1.jpg"},{"src":"https://example.com/img2.jpg","width":1200,"height":800,"alt":"Two","fileName":"img2.jpg"}],"caption":"Two shots"},{"type":"toggle","version":1,"heading":"FAQ","content":"<p>Answer</p>"},{"type":"image","version":1,"src":"https://example.com/hero.png","width":1600,"height":900,"title":"Hero","alt":"Hero alt","caption":"Hero caption","cardWidth":"wide","href":"https://spooky.sh"},{"type":"video","version":1,"src":"https://example.com/demo.mp4","caption":"Demo","width":1920,"height":1080,"thumbnailSrc":"https://example.com/thumb.jpg","loop":true},{"type":"audio","version":1,"src":"https://example.com/pod.mp3","title":"Episode 1","duration":184.5,"thumbnailSrc":"https://example.com/cover.jpg"},{"type":"button","version":1,"buttonText":"Subscribe","buttonUrl":"https://spooky.sh/signup","alignment":"center"},{"type":"paywall","version":1},{"type":"signup","version":1,"alignment":"left","backgroundColor":"#15171a","backgroundImageSrc":"https://example.com/bg.jpg","header":"Join us","subheader":"Weekly updates"},{"type":"header","version":2,"header":"Launch","subheader":"v6.80","backgroundImageSrc":"https://example.com/hdr.jpg"},{"type":"future-ghost-widget","version":9,"customPayload":{"nested":[1,2,3],"flag":true}}],"direction":"ltr","format":"","indent":0,"type":"root","version":1}}"##
    }

    #[test]
    fn lossless_lexical_round_trip_all_cards_and_opaque() {
        let raw = sample_multi_card_lexical();
        let doc = parse_lexical_document(raw).expect("parse should succeed");
        assert_eq!(doc.blocks.len(), 14);
        assert!(matches!(doc.blocks[0], SpookyBlock::Heading { level: 1, .. }));
        assert!(matches!(doc.blocks[2], SpookyBlock::Callout { .. }));
        assert!(matches!(doc.blocks[11], SpookyBlock::OpaqueCard { ref node_type, .. } if node_type == "signup"));
        assert!(matches!(doc.blocks[12], SpookyBlock::OpaqueCard { ref node_type, .. } if node_type == "header"));
        assert!(matches!(doc.blocks[13], SpookyBlock::OpaqueCard { ref node_type, .. } if node_type == "future-ghost-widget"));

        // Document wire JSON round-trip
        let wire = doc.to_json();
        let doc2 = SpookyDocument::from_json(&wire).expect("wire round-trip");
        assert_eq!(doc, doc2);

        // Lexical JSON round-trip preserves every card, attribute, and unknown node
        let reserialized = serialize_lexical_document(&doc2);
        let parsed = parse_json(&reserialized).expect("valid lexical json");
        let children = parsed.root().get("root").unwrap().get("children").unwrap().as_array().unwrap();
        assert_eq!(children.len(), 14);

        // Check video extra field `loop: true` preserved
        let video = children.get(7).unwrap();
        assert_eq!(video.get("loop").and_then(|v| v.as_bool()), Some(true));
        // Check link attributes preserved
        let para = children.get(1).unwrap();
        let link = para.get("children").unwrap().as_array().unwrap().get(3).unwrap();
        assert_eq!(link.get("rel").and_then(|v| v.as_str()), Some("noopener"));
        assert_eq!(link.get("target").and_then(|v| v.as_str()), Some("_blank"));
        assert_eq!(link.get("title").and_then(|v| v.as_str()), Some("Docs"));
        // Check future unknown card preserved verbatim
        let future = children.get(13).unwrap();
        assert_eq!(future.get("type").and_then(|v| v.as_str()), Some("future-ghost-widget"));
        assert_eq!(
            future.get("customPayload").unwrap().get("flag").and_then(|v| v.as_bool()),
            Some(true)
        );

        // HTML rendering matches before and after round-trip
        let r1 = render_lexical_full(raw, "https://example.com");
        let r2 = render_lexical_full(&reserialized, "https://example.com");
        assert_eq!(r1, r2);
    }

    #[test]
    fn markdown_projection_round_trip_preserves_rich_cards_across_edits() {
        let raw = sample_multi_card_lexical();
        let doc = parse_lexical_document(raw).expect("parse");
        let proj = document_to_markdown(&doc);

        assert!(proj.markdown.contains("# Hello Spooky"));
        assert!(proj.markdown.contains("**bold**"));
        assert!(proj.markdown.contains("<!-- spooky-card:c0 -->"));
        assert!(proj.preserved_cards.len() >= 10);

        // Simulate user editing the heading and adding a new paragraph + checklist in Markdown mode
        let edited_md = proj.markdown.replace(
            "# Hello Spooky",
            "# Hello Spooky Updated\n\n- [x] Ship Rust core\n- [ ] Build iOS app",
        );

        let restored = markdown_to_document(&edited_md, &proj.preserved_cards);
        let restored_lexical = serialize_lexical_document(&restored);
        let reparsed = parse_lexical_document(&restored_lexical).expect("reparse");

        // Heading updated, checklist added, ALL preserved Ghost cards intact!
        assert!(matches!(&reparsed.blocks[0], SpookyBlock::Heading { level: 1, .. }));
        assert!(matches!(&reparsed.blocks[1], SpookyBlock::List { list_type: ListType::Check, items, .. } if items.len() == 2 && items[0].checked == Some(true) && items[1].checked == Some(false)));
        assert!(reparsed.blocks.iter().any(|b| matches!(b, SpookyBlock::Callout { text, .. } if text == "Important edge note")));
        assert!(reparsed.blocks.iter().any(|b| matches!(b, SpookyBlock::Bookmark { url, .. } if url == "https://spooky.sh")));
        assert!(reparsed.blocks.iter().any(|b| matches!(b, SpookyBlock::Gallery { images, .. } if images.len() == 2)));
        assert!(reparsed.blocks.iter().any(|b| matches!(b, SpookyBlock::OpaqueCard { node_type, .. } if node_type == "signup")));
        assert!(reparsed.blocks.iter().any(|b| matches!(b, SpookyBlock::OpaqueCard { node_type, .. } if node_type == "future-ghost-widget")));
    }

    #[test]
    fn extract_media_and_rewrite_urls_safely() {
        let raw = sample_multi_card_lexical();
        let urls = extract_media_urls(raw).expect("extract media");
        assert!(urls.contains(&"https://example.com/img1.jpg".to_string()));
        assert!(urls.contains(&"https://example.com/img2.jpg".to_string()));
        assert!(urls.contains(&"https://example.com/hero.png".to_string()));
        assert!(urls.contains(&"https://example.com/demo.mp4".to_string()));
        assert!(urls.contains(&"https://example.com/thumb.jpg".to_string()));
        assert!(urls.contains(&"https://example.com/pod.mp3".to_string()));
        assert!(urls.contains(&"https://example.com/bg.jpg".to_string()));
        assert!(urls.contains(&"https://example.com/hdr.jpg".to_string()));

        // Rewrite origin -> __GHOST_URL__ and verify valid JSON + whole-origin boundary
        let stored = rewrite_document_urls(raw, "https://example.com", "__GHOST_URL__")
            .expect("rewrite");
        assert!(parse_json(&stored).is_some());
        assert!(stored.contains("__GHOST_URL__/hero.png"));
        assert!(!stored.contains("https://example.com/hero.png"));

        // Rewrite back to a new custom domain
        let moved = rewrite_document_urls(&stored, "__GHOST_URL__", "https://news.example.com")
            .expect("rewrite back");
        assert!(moved.contains("https://news.example.com/hero.png"));
    }

    #[test]
    fn single_pass_render_post_bundle_markdown_html_lexical_and_sandbox() {
        // 1. Markdown with GFM table, code span, image, and unsafe link
        let long_body = "Spooky renders Ghost posts at edge speed. ".repeat(40);
        let md = format!(
            "# Title\n\n{long_body}\n\nRead `code` and [bad](javascript:alert(1)).\n\n![Pic](https://example.com/content/images/a.png)\n\n| Col | Val |\n| :--- | ---: |\n| A | **1** |"
        );
        let bundle = render_post_bundle(PostBundleInput {
            lexical: None,
            markdown: Some(md),
            html: None,
            site_url: "https://example.com".to_string(),
            additional_images: 1,
            sandbox: true,
        })
        .expect("markdown bundle");
        assert!(bundle.lexical.contains("__GHOST_URL__/content/images/a.png"));
        assert!(bundle.html.contains("__GHOST_URL__/content/images/a.png"));
        assert!(bundle.html.contains("<h1"));
        assert!(bundle.html.contains("<table>"));
        assert!(!bundle.html.contains("javascript:"));
        assert!(bundle.plaintext.contains("Title"));
        assert!(bundle.reading_time >= 1);
        assert_eq!(bundle.media_urls, vec!["__GHOST_URL__/content/images/a.png"]);
        assert!(bundle.errors.is_empty());

        // 2. HTML with sandbox XSS stripping
        let xss_bundle = render_post_bundle(PostBundleInput {
            lexical: None,
            markdown: None,
            html: Some("<p>Safe</p><script>alert(1)</script><img src=\"https://example.com/x.png\" onerror=\"alert(2)\">".to_string()),
            site_url: "https://example.com".to_string(),
            additional_images: 0,
            sandbox: true,
        })
        .expect("html bundle");
        assert!(!xss_bundle.html.contains("<script"));
        assert!(!xss_bundle.html.contains("onerror"));
        assert!(xss_bundle.html.contains("Safe"));
    }

    #[test]
    fn merge_lexical_documents_disjoint_and_conflict() {
        let p = |text: &str| {
            format!(
                "{{\"type\":\"paragraph\",\"version\":1,\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[{{\"type\":\"extended-text\",\"version\":1,\"text\":\"{text}\",\"format\":0,\"style\":\"\",\"mode\":\"normal\",\"detail\":0}}]}}"
            )
        };
        let wrap = |blocks: &[String]| {
            format!(
                "{{\"root\":{{\"children\":[{}],\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"type\":\"root\",\"version\":1}}}}",
                blocks.join(",")
            )
        };
        let callout = String::from(
            r#"{"type":"callout","version":1,"calloutText":"Added on desktop","calloutEmoji":"🔥","backgroundColor":"blue"}"#,
        );

        let base = wrap(&[p("P1"), p("P2"), p("P3"), p("P4")]);
        // Local (iOS offline) edited P2
        let local = wrap(&[p("P1"), p("P2 edited on iOS"), p("P3"), p("P4")]);
        // Remote (Desktop) appended a Callout after P4
        let remote = wrap(&[p("P1"), p("P2"), p("P3"), p("P4"), callout.clone()]);

        let merged = merge_lexical_documents(&base, &local, &remote).expect("merge");
        assert_eq!(merged.status, MergeStatus::Merged);
        assert!(merged.conflicts.is_empty());
        assert!(merged.lexical.contains("P2 edited on iOS"));
        assert!(merged.lexical.contains("Added on desktop"));

        // Divergent edit to the SAME block P2 -> conflict!
        let remote_conflict = wrap(&[p("P1"), p("P2 edited on Desktop"), p("P3"), p("P4")]);
        let res = merge_lexical_documents(&base, &local, &remote_conflict).expect("conflict merge");
        assert_eq!(res.status, MergeStatus::Conflict);
        assert_eq!(res.conflicts.len(), 1);
        assert_eq!(res.conflicts[0].index, 1);
        assert!(res.conflicts[0].base_json.contains("\"P2\""));
        assert!(res.conflicts[0].local_json.contains("P2 edited on iOS"));
        assert!(res.conflicts[0].remote_json.contains("P2 edited on Desktop"));
    }

    #[test]
    fn bench_native_render_post_bundle_2000_words() {
        let sentence = "Spooky runs Ghost 6.80 natively on Cloudflare Workers with a shared pure-Rust content engine powering edge SSR and Apple native apps. ";
        let paragraph = sentence.repeat(5);
        let mut sections = vec![String::from("# Performance Benchmark Post")];
        for s in 1..=19 {
            sections.push(format!(
                "## Section {s}\n\n{paragraph}\n\n- Bullet **bold** item with `inline_code_{s}`\n- Link to [docs](https://example.com/section-{s})"
            ));
        }
        sections.push(String::from(
            "![Benchmark Hero](https://example.com/content/images/bench.png)",
        ));
        sections.push(String::from(
            "| Engine | Latency | Memory |\n| :--- | :---: | ---: |\n| **spooky-core** | `< 1 ms` | Minimal |",
        ));
        let md = sections.join("\n\n");

        // Warmup
        let first = render_post_bundle(PostBundleInput {
            lexical: None,
            markdown: Some(md.clone()),
            html: None,
            site_url: String::from("https://example.com"),
            additional_images: 1,
            sandbox: false,
        })
        .expect("warmup");
        assert!(first.reading_time >= 7);
        assert!(first.errors.is_empty());

        let iterations = 50u32;
        let t0 = std::time::Instant::now();
        for _ in 0..iterations {
            let _ = render_post_bundle(PostBundleInput {
                lexical: None,
                markdown: Some(md.clone()),
                html: None,
                site_url: String::from("https://example.com"),
                additional_images: 1,
                sandbox: false,
            })
            .expect("bench run");
        }
        let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
        let avg_ms = elapsed_ms / (iterations as f64);
        eprintln!(
            "[bench-native] render_post_bundle (2,000-word multi-card Markdown): avg={avg_ms:.3}ms over {iterations} runs (lexical={}B, html={}B, rt={}min)",
            first.lexical.len(),
            first.html.len(),
            first.reading_time
        );
    }

    #[test]
    #[ignore]
    fn bench_core_lifecycle() {
        use std::hint::black_box;
        use std::time::Instant;

        let sentence = "Spooky runs Ghost 6.80 natively on Cloudflare Workers with a shared pure-Rust content engine powering edge SSR and Apple native apps. ";
        let paragraph = sentence.repeat(5);
        let mut sections = vec![String::from("# Performance Benchmark Post")];
        for s in 1..=19 {
            sections.push(format!(
                "## Section {s}\n\n{paragraph}\n\n- Bullet **bold** item with `inline_code_{s}`\n- Link to [docs](https://example.com/section-{s})"
            ));
        }
        sections.push(String::from("![Benchmark Hero](https://example.com/content/images/bench.png)"));
        sections.push(String::from("| Engine | Latency | Memory |\n| :--- | :---: | ---: |\n| **spooky-core** | `< 1 ms` | Minimal |"));
        let md = sections.join("\n\n");

        let bundle = render_post_bundle(PostBundleInput {
            lexical: None,
            markdown: Some(md.clone()),
            html: None,
            site_url: String::from("https://example.com"),
            additional_images: 1,
            sandbox: false,
        })
        .unwrap();
        let doc = parse_lexical_document(&bundle.lexical).unwrap();

        // Build 200-block docs for 3-way merge benchmark
        let mk_p = |text: &str| {
            format!(
                r#"{{"type":"paragraph","version":1,"direction":"ltr","format":"","indent":0,"children":[{{"type":"extended-text","version":1,"text":"{text}","format":0,"style":"","mode":"normal","detail":0}}]}}"#
            )
        };
        let wrap = |blocks: &[String]| {
            format!(
                r#"{{"root":{{"children":[{}],"direction":"ltr","format":"","indent":0,"type":"root","version":1}}}}"#,
                blocks.join(",")
            )
        };
        let base_blocks: Vec<String> = (0..200).map(|i| mk_p(&format!("Block number {i} content"))).collect();
        let mut local_blocks = base_blocks.clone();
        local_blocks[12] = mk_p("Block 12 edited locally");
        local_blocks.insert(80, mk_p("Inserted locally at 80"));
        let mut remote_blocks = base_blocks.clone();
        remote_blocks[150] = mk_p("Block 150 edited remotely");
        remote_blocks.push(mk_p("Appended remotely"));
        let base_lex = wrap(&base_blocks);
        let local_lex = wrap(&local_blocks);
        let remote_lex = wrap(&remote_blocks);

        fn run(name: &str, bytes_per_iter: usize, iters: u32, mut f: impl FnMut() -> usize) {
            for _ in 0..5 {
                black_box(f());
            }
            let t0 = Instant::now();
            let mut acc = 0usize;
            for _ in 0..iters {
                acc = acc.wrapping_add(black_box(f()));
            }
            black_box(acc);
            let ns = t0.elapsed().as_nanos() as f64 / iters as f64;
            let mbs = (bytes_per_iter as f64 / (1024.0 * 1024.0)) / (ns * 1e-9);
            eprintln!("[bench:spooky-core] {name:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)");
        }

        run("render_post_bundle (2k md)", md.len(), 200, || {
            render_post_bundle(PostBundleInput {
                lexical: None,
                markdown: Some(md.clone()),
                html: None,
                site_url: String::from("https://example.com"),
                additional_images: 1,
                sandbox: false,
            })
            .unwrap()
            .html
            .len()
        });
        run("render_post_bundle (lex)", bundle.lexical.len(), 400, || {
            render_post_bundle(PostBundleInput {
                lexical: Some(bundle.lexical.clone()),
                markdown: None,
                html: None,
                site_url: String::from("https://example.com"),
                additional_images: 1,
                sandbox: false,
            })
            .unwrap()
            .html
            .len()
        });
        run("serialize_lexical_document", bundle.lexical.len(), 1_000, || {
            serialize_lexical_document(black_box(&doc)).len()
        });
        run("doc <-> markdown roundtrip", md.len(), 400, || {
            let proj = document_to_markdown(black_box(&doc));
            let d2 = markdown_to_document(&proj.markdown, &proj.preserved_cards);
            d2.blocks.len()
        });
        run("merge_lexical (200 blocks)", base_lex.len(), 300, || {
            merge_lexical_documents(black_box(&base_lex), black_box(&local_lex), black_box(&remote_lex))
                .unwrap()
                .lexical
                .len()
        });
    }
}
