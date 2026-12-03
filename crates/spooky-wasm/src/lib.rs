//! Thin WebAssembly facade over `spooky-core`.
//!
//! Preserves 100% of existing `spooky-wasm` (formerly `ghost-wasm`) exports and exposes the
//! full `spooky-core` canonical Ghost 6.80 content lifecycle & single-pass `render_post_bundle`.

use spooky_core::lifecycle;
use spooky_html as html;
use spooky_json as json;
use spooky_kernels::{bcrypt, csv, zip, zstd_codec};
use spooky_lexical as lexical;
use wasm_bindgen::prelude::*;

/// Reusable input buffer in WASM linear memory so JS can write UTF-8 directly via
/// `TextEncoder.encodeInto` without `wasm-bindgen`'s byte-by-byte JS charCode loop.
#[wasm_bindgen]
pub struct CsvInputBuffer {
    inner: csv::CsvInputBuffer,
}

#[wasm_bindgen]
impl CsvInputBuffer {
    #[wasm_bindgen(constructor)]
    pub fn new(cap: usize) -> Self {
        Self {
            inner: csv::CsvInputBuffer::new(cap),
        }
    }

    pub fn ptr(&mut self) -> *mut u8 {
        self.inner.ptr()
    }

    pub fn cap(&self) -> usize {
        self.inner.cap()
    }

    pub fn reserve_total(&mut self, written: usize, new_cap: usize) -> *mut u8 {
        self.inner.reserve_total(written, new_cap)
    }
}

/// Output buffers and parse status returned from WASM to JS.
#[wasm_bindgen]
pub struct CsvParseResult {
    inner: csv::CsvParseResult,
}

#[wasm_bindgen]
impl CsvParseResult {
    #[wasm_bindgen(getter)]
    pub fn status(&self) -> u8 {
        self.inner.status()
    }

    #[wasm_bindgen(getter)]
    pub fn rows(&self) -> u32 {
        self.inner.rows()
    }

    pub fn data_ptr(&self) -> *const u8 {
        self.inner.data_ptr()
    }

    pub fn data_len(&self) -> usize {
        self.inner.data_len()
    }

    pub fn meta_ptr(&self) -> *const u32 {
        self.inner.meta_ptr()
    }

    pub fn meta_len(&self) -> usize {
        self.inner.meta_len()
    }
}

// ---- Existing Exports (100% Backwards Compatible) ----

#[wasm_bindgen]
pub fn decode_html_entities(text: &str) -> String {
    html::decode_html_entities(text)
}

#[wasm_bindgen]
pub fn html_to_plaintext(html_in: &str) -> String {
    html::html_to_plaintext(html_in)
}

#[wasm_bindgen]
pub fn sanitize_caption_html(raw: &str) -> String {
    html::sanitize_caption_html(raw)
}

#[wasm_bindgen]
pub fn wasm_sanitize_sandbox_html(html_in: &str) -> String {
    html::sanitize_sandbox_html(html_in)
}

#[wasm_bindgen]
pub fn downsize_html(html_in: &str, words: u32, characters: u32) -> String {
    html::downsize_html(html_in, words, characters)
}

#[wasm_bindgen]
pub fn reading_minutes(html_in: &str, additional_images: u32) -> u32 {
    html::reading_minutes(html_in, additional_images)
}

#[wasm_bindgen]
pub fn scan_spooky_directives(html_in: &str) -> String {
    html::scan_spooky_directives(html_in)
}

#[wasm_bindgen]
pub fn extract_search_document(html_in: &str) -> String {
    html::extract_search_document(html_in)
}

#[wasm_bindgen]
pub fn lexical_from_html(html_in: &str) -> String {
    lexical::lexical_from_html(html_in)
}

#[wasm_bindgen]
pub fn render_mobiledoc(raw: &str) -> String {
    lexical::render_mobiledoc(raw)
}

#[wasm_bindgen]
pub fn render_lexical_fast(lexical_json: &str, site_url: &str) -> Option<String> {
    lexical::render_lexical_fast(lexical_json, site_url)
}

#[wasm_bindgen]
pub fn render_lexical_full(lexical_json: &str, site_url: &str) -> String {
    lexical::render_lexical_full(lexical_json, site_url)
}

#[wasm_bindgen]
pub fn render_markdown(markdown: &str) -> String {
    spooky_markdown::render_markdown(markdown)
}

#[wasm_bindgen]
pub fn csv_parse_owned_input(input: CsvInputBuffer, len: usize) -> CsvParseResult {
    CsvParseResult {
        inner: csv::parse_owned_input(input.inner, len),
    }
}

#[wasm_bindgen]
pub fn csv_parse_bytes(bytes: &[u8]) -> CsvParseResult {
    CsvParseResult {
        inner: csv::parse_bytes(bytes),
    }
}

#[wasm_bindgen]
pub fn safe_unzip(
    bytes: &[u8],
    max_entries: u32,
    max_file_bytes: u32,
    max_total_bytes: u32,
) -> Result<Vec<u8>, JsError> {
    zip::safe_unzip(bytes, max_entries, max_file_bytes, max_total_bytes)
        .map_err(|msg| JsError::new(&msg))
}

#[wasm_bindgen]
pub fn verify_bcrypt(password: &str, hash: &str) -> bool {
    bcrypt::verify_bcrypt(password, hash)
}

#[wasm_bindgen]
pub fn zstd_blob_encode(input: &[u8]) -> Result<Vec<u8>, JsError> {
    zstd_codec::encode_blob(input).map_err(|msg| JsError::new(&msg))
}

#[wasm_bindgen]
pub fn zstd_blob_decode(input: &[u8]) -> Result<Vec<u8>, JsError> {
    zstd_codec::decode_blob(input).map_err(|msg| JsError::new(&msg))
}

// ---- New Spooky Core Content Lifecycle Exports ----

#[wasm_bindgen]
pub fn parse_lexical_document(lexical_json: &str) -> Result<String, JsError> {
    lifecycle::parse_lexical_document(lexical_json)
        .map(|doc| doc.to_json())
        .map_err(|msg| JsError::new(&msg))
}

#[wasm_bindgen]
pub fn serialize_lexical_document(doc_json: &str) -> Result<String, JsError> {
    let doc = spooky_core::SpookyDocument::from_json(doc_json)
        .map_err(|msg| JsError::new(&msg))?;
    Ok(lifecycle::serialize_lexical_document(&doc))
}

#[wasm_bindgen]
pub fn lexical_to_markdown(lexical_json: &str) -> Result<String, JsError> {
    let doc = lifecycle::parse_lexical_document(lexical_json)
        .map_err(|msg| JsError::new(&msg))?;
    Ok(lifecycle::document_to_markdown(&doc).to_json())
}

#[wasm_bindgen]
pub fn markdown_to_lexical(markdown: &str, preserved_cards_json: &str) -> Result<String, JsError> {
    let preserved = lifecycle::PreservedCard::parse_list_json(preserved_cards_json)
        .map_err(|msg| JsError::new(&msg))?;
    let doc = lifecycle::markdown_to_document(markdown, &preserved);
    Ok(lifecycle::serialize_lexical_document(&doc))
}

#[wasm_bindgen]
pub fn render_post_bundle(input_json: &str) -> Result<String, JsError> {
    let input = lifecycle::PostBundleInput::from_json(input_json)
        .map_err(|msg| JsError::new(&msg))?;
    let bundle = lifecycle::render_post_bundle(input)
        .map_err(|msg| JsError::new(&msg))?;
    Ok(bundle.to_json())
}

#[wasm_bindgen]
pub fn extract_media_urls(lexical_json: &str) -> Result<String, JsError> {
    let urls = lifecycle::extract_media_urls(lexical_json)
        .map_err(|msg| JsError::new(&msg))?;
    let mut out = String::with_capacity(2 + urls.len() * 48);
    out.push('[');
    for (i, u) in urls.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        json::push_json_str(&mut out, u);
    }
    out.push(']');
    Ok(out)
}

#[wasm_bindgen]
pub fn rewrite_document_urls(
    lexical_json: &str,
    from_prefix: &str,
    to_prefix: &str,
) -> Result<String, JsError> {
    lifecycle::rewrite_document_urls(lexical_json, from_prefix, to_prefix)
        .map_err(|msg| JsError::new(&msg))
}

#[wasm_bindgen]
pub fn merge_lexical_documents(
    base_json: &str,
    local_json: &str,
    remote_json: &str,
) -> Result<String, JsError> {
    lifecycle::merge_lexical_documents(base_json, local_json, remote_json)
        .map(|res| res.to_json())
        .map_err(|msg| JsError::new(&msg))
}

// ---- Streaming Backup / ZIP Acceleration Exports ----

#[wasm_bindgen]
pub struct Crc32ScratchBuffer {
    inner: zip::Crc32ScratchBuffer,
}

#[wasm_bindgen]
impl Crc32ScratchBuffer {
    #[wasm_bindgen(constructor)]
    pub fn new(cap: usize) -> Self {
        Self {
            inner: zip::Crc32ScratchBuffer::new(cap),
        }
    }

    pub fn ptr(&mut self) -> *mut u8 {
        self.inner.ptr()
    }

    pub fn cap(&self) -> usize {
        self.inner.cap()
    }

    pub fn update(&self, previous_crc: u32, len: usize) -> u32 {
        self.inner.update(previous_crc, len)
    }
}

#[wasm_bindgen]
pub fn crc32_update(previous_crc: u32, bytes: &[u8]) -> u32 {
    zip::crc32_ieee_update(previous_crc, bytes)
}
