use spooky_ffi::{
    spooky_core_version, spooky_extract_media_urls, spooky_lexical_to_markdown,
    spooky_markdown_to_lexical, spooky_merge_lexical_documents, spooky_parse_lexical,
    spooky_reading_minutes, spooky_render_lexical_html, spooky_render_post_bundle,
    spooky_result_free, spooky_rewrite_document_urls, spooky_serialize_lexical, SpookyResult,
};

fn take_result(res: SpookyResult) -> Result<String, String> {
    let out = if res.ok {
        if res.data_len == 0 || res.data_ptr.is_null() {
            Ok(String::new())
        } else {
            let slice = unsafe { core::slice::from_raw_parts(res.data_ptr, res.data_len) };
            Ok(std::str::from_utf8(slice).expect("valid utf8").to_string())
        }
    } else if res.err_len == 0 || res.err_ptr.is_null() {
        Err(String::new())
    } else {
        let slice = unsafe { core::slice::from_raw_parts(res.err_ptr, res.err_len) };
        Err(std::str::from_utf8(slice).expect("valid utf8").to_string())
    };
    spooky_result_free(res);
    out
}

#[test]
fn ffi_version_and_null_and_invalid_utf8_safety() {
    let ver = take_result(spooky_core_version()).expect("version ok");
    assert!(!ver.is_empty());

    // Null pointer with non-zero length must return clean error (never crash)
    let err = take_result(spooky_parse_lexical(core::ptr::null(), 16)).unwrap_err();
    assert!(err.contains("null pointer"));

    // Invalid UTF-8 bytes must return clean error
    let bad_utf8: [u8; 3] = [0xff, 0xfe, 0xfd];
    let err = take_result(spooky_parse_lexical(bad_utf8.as_ptr(), bad_utf8.len())).unwrap_err();
    assert!(err.contains("invalid UTF-8"));

    // Empty slice with null pointer returns parse error (not UB)
    let err = take_result(spooky_parse_lexical(core::ptr::null(), 0)).unwrap_err();
    assert!(err.contains("invalid Lexical JSON"));

    // Reading minutes handles null/bad utf8 safely
    assert_eq!(spooky_reading_minutes(core::ptr::null(), 10, 0), 0);
    assert_eq!(spooky_reading_minutes(bad_utf8.as_ptr(), bad_utf8.len(), 0), 0);
}

#[test]
fn ffi_full_content_lifecycle_round_trip_and_merge() {
    let sample_lexical = r#"{"root":{"children":[{"type":"extended-heading","version":1,"tag":"h2","direction":"ltr","format":"","indent":0,"children":[{"type":"extended-text","version":1,"text":"Apple Native","format":0,"style":"","mode":"normal","detail":0}]},{"type":"callout","version":1,"calloutText":"Syncs cleanly","calloutEmoji":"📱","backgroundColor":"green"},{"type":"image","version":1,"src":"https://example.com/img.png","alt":"Hero","caption":"Cap","cardWidth":"wide","href":""}],"direction":"ltr","format":"","indent":0,"type":"root","version":1}}"#;

    // 1. Parse -> Serialize round-trip
    let doc_json =
        take_result(spooky_parse_lexical(sample_lexical.as_ptr(), sample_lexical.len()))
            .expect("parse ok");
    let reserialized =
        take_result(spooky_serialize_lexical(doc_json.as_ptr(), doc_json.len()))
            .expect("serialize ok");
    assert!(reserialized.contains("Syncs cleanly"));

    // 2. Lexical -> Markdown -> Lexical preserving Callout + wide Image
    let proj_json = take_result(spooky_lexical_to_markdown(
        sample_lexical.as_ptr(),
        sample_lexical.len(),
    ))
    .expect("to markdown ok");
    assert!(proj_json.contains("## Apple Native"));
    assert!(proj_json.contains("spooky-card:c0"));

    // Extract preservedCards array from projection JSON
    let parsed_proj = spooky_core::json::parse_json(&proj_json).unwrap();
    let md = parsed_proj.root().get("markdown").unwrap().as_str().unwrap();
    let cards_json = parsed_proj.root().get("preservedCards").unwrap().to_json_string();

    let restored_lex = take_result(spooky_markdown_to_lexical(
        md.as_ptr(),
        md.len(),
        cards_json.as_ptr(),
        cards_json.len(),
    ))
    .expect("from markdown ok");
    assert!(restored_lex.contains("\"type\":\"callout\""));
    assert!(restored_lex.contains("\"cardWidth\":\"wide\""));

    // 3. Render HTML
    let site_url = "https://example.com";
    let html_json = take_result(spooky_render_lexical_html(
        restored_lex.as_ptr(),
        restored_lex.len(),
        site_url.as_ptr(),
        site_url.len(),
    ))
    .expect("render html ok");
    assert!(html_json.contains("kg-callout-card"));

    // 4. Extract media URLs & Rewrite URLs
    let media_json = take_result(spooky_extract_media_urls(
        restored_lex.as_ptr(),
        restored_lex.len(),
    ))
    .expect("extract media ok");
    assert!(media_json.contains("https://example.com/img.png"));

    let to_prefix = "__GHOST_URL__";
    let rewritten = take_result(spooky_rewrite_document_urls(
        restored_lex.as_ptr(),
        restored_lex.len(),
        site_url.as_ptr(),
        site_url.len(),
        to_prefix.as_ptr(),
        to_prefix.len(),
    ))
    .expect("rewrite ok");
    assert!(rewritten.contains("__GHOST_URL__/img.png"));

    // 5. Render post bundle (single pass)
    let words = "Spooky edge content engine running natively. ".repeat(35);
    let bundle_in = format!(
        r##"{{"markdown":"# Hello\n\nBody text with **bold**. {words}","siteUrl":"https://example.com","additionalImages":0,"sandbox":false}}"##
    );
    let bundle_out = take_result(spooky_render_post_bundle(
        bundle_in.as_ptr(),
        bundle_in.len(),
    ))
    .expect("bundle ok");
    assert!(bundle_out.contains("\"readingTime\":1"));
    assert!(bundle_out.contains("<strong>bold</strong>"));

    // 6. 3-way merge
    let p = |t: &str| {
        format!(
            "{{\"type\":\"paragraph\",\"version\":1,\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[{{\"type\":\"extended-text\",\"version\":1,\"text\":\"{t}\",\"format\":0,\"style\":\"\",\"mode\":\"normal\",\"detail\":0}}]}}"
        )
    };
    let doc_wrap = |items: &[String]| {
        format!(
            "{{\"root\":{{\"children\":[{}],\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"type\":\"root\",\"version\":1}}}}",
            items.join(",")
        )
    };
    let base = doc_wrap(&[p("A"), p("B")]);
    let local = doc_wrap(&[p("A-local"), p("B")]);
    let remote = doc_wrap(&[p("A"), p("B-remote")]);
    let merge_out = take_result(spooky_merge_lexical_documents(
        base.as_ptr(),
        base.len(),
        local.as_ptr(),
        local.len(),
        remote.as_ptr(),
        remote.len(),
    ))
    .expect("merge ok");
    assert!(merge_out.contains("\"status\":\"merged\""));
    assert!(merge_out.contains("A-local"));
    assert!(merge_out.contains("B-remote"));

    // 7. Reading minutes (CJK: 500 chars/min -> 350 CJK chars => ~42s => rounds to 1 min)
    let html_sample = format!("<p>{}</p>", "日本語のテキストを読むテストです。".repeat(25));
    let mins = spooky_reading_minutes(html_sample.as_ptr(), html_sample.len(), 0);
    assert_eq!(mins, 1);
}
