//! Native Rust release benchmark runner over the exact same generated corpus
//! used by `benchmarks/bench-node.mjs` (Stock Ghost Node.js vs spooky-rs WASM vs Native Rust).

use std::fs;
use std::hint::black_box;
use std::path::PathBuf;
use std::time::Instant;

use spooky_core::html::{html_to_plaintext, plaintext_and_reading_minutes};
use spooky_core::json;
use spooky_core::lexical::{lexical_from_html, render_lexical_full};
use spooky_core::markdown::render_markdown;

const SITE_URL: &str = "https://example.com";

struct Stats {
    mean_ms: f64,
    p50_ms: f64,
    p95_ms: f64,
}

fn bench<F: FnMut() -> usize>(warmup: usize, iters: usize, mut f: F) -> Stats {
    let mut acc = 0usize;
    for _ in 0..warmup {
        acc = acc.wrapping_add(black_box(f()));
    }
    let mut samples = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        acc = acc.wrapping_add(black_box(f()));
        samples.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    black_box(acc);
    samples.sort_by(|a, b| a.total_cmp(b));
    let mean_ms = samples.iter().sum::<f64>() / samples.len() as f64;
    let p50_ms = samples[samples.len() / 2];
    let p95_ms = samples[(samples.len() * 95) / 100];
    Stats {
        mean_ms,
        p50_ms,
        p95_ms,
    }
}

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let gen_dir = manifest_dir.join("../../benchmarks/generated");

    let all_fixtures_raw = fs::read_to_string(gen_dir.join("all-fixtures.json"))
        .expect("Run `node benchmarks/bench-node.mjs` first to generate benchmarks/generated/");
    let kitchen_sink = fs::read_to_string(gen_dir.join("kitchen-sink.json")).unwrap();
    let long_lexical = fs::read_to_string(gen_dir.join("long-post-lexical.json")).unwrap();
    let long_md = fs::read_to_string(gen_dir.join("long-post.md")).unwrap();
    let long_html = fs::read_to_string(gen_dir.join("long-post.html")).unwrap();
    let semantic_html = fs::read_to_string(gen_dir.join("long-post-semantic.html")).unwrap();

    // Parse all-fixtures.json via spooky_json (zero external deps!)
    let doc = json::parse_json(&all_fixtures_raw).expect("valid all-fixtures.json");
    let mut fixtures: Vec<String> = Vec::new();
    if let Some(arr) = doc.root().as_array() {
        for item in arr.iter() {
            if let Some(lex) = item.get("lexical").and_then(|v| v.as_str()) {
                fixtures.push(lex.to_owned());
            }
        }
    }
    assert!(!fixtures.is_empty(), "expected fixtures");

    let rows: Vec<(&str, Stats)> = vec![
        (
            "lexical_30_fixtures",
            bench(50, 500, || {
                let mut n = 0;
                for f in &fixtures {
                    n += render_lexical_full(black_box(f), SITE_URL).len();
                }
                n
            }),
        ),
        (
            "lexical_kitchen_sink",
            bench(100, 1000, || {
                render_lexical_full(black_box(&kitchen_sink), SITE_URL).len()
            }),
        ),
        (
            "lexical_2k_post",
            bench(100, 1000, || {
                render_lexical_full(black_box(&long_lexical), SITE_URL).len()
            }),
        ),
        (
            "markdown_2k_post",
            bench(100, 1000, || render_markdown(black_box(&long_md)).len()),
        ),
        (
            "html_to_plaintext_2k",
            bench(200, 2000, || html_to_plaintext(black_box(&long_html)).len()),
        ),
        (
            "html_to_lexical_2k",
            bench(100, 1000, || lexical_from_html(black_box(&semantic_html)).len()),
        ),
        (
            "full_publish_pipeline_2k",
            bench(100, 1000, || {
                let html = render_lexical_full(black_box(&long_lexical), SITE_URL);
                let (plain, rt) = plaintext_and_reading_minutes(&html, 0);
                html.len() + plain.len() + rt as usize
            }),
        ),
    ];

    println!("{{");
    for (i, (id, s)) in rows.iter().enumerate() {
        let comma = if i + 1 < rows.len() { "," } else { "" };
        println!(
            "  \"{id}\": {{\"meanMs\": {:.6}, \"p50Ms\": {:.6}, \"p95Ms\": {:.6}}}{comma}",
            s.mean_ms, s.p50_ms, s.p95_ms
        );
    }
    println!("}}");
}
