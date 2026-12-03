//! Panic-safe, memory-safe C ABI facade over `spooky-core` for Apple native targets
//! (iOS / iPadOS / macOS via `SpookyCore.xcframework` & Swift 6).

use std::panic::{catch_unwind, AssertUnwindSafe};

use spooky_core::{lifecycle, SpookyDocument, SPOOKY_CORE_VERSION};
use spooky_html as html;
use spooky_json as json;

const MAX_FFI_INPUT_BYTES: usize = 64 * 1024 * 1024;

/// Owned result buffer returned across the C ABI.
///
/// Callers MUST free every returned `SpookyResult` exactly once with `spooky_result_free`.
#[repr(C)]
pub struct SpookyResult {
    pub ok: bool,
    pub data_ptr: *mut u8,
    pub data_len: usize,
    pub err_ptr: *mut u8,
    pub err_len: usize,
}

impl SpookyResult {
    fn from_ok(data: String) -> Self {
        let (ptr, len) = into_raw_utf8(data);
        Self {
            ok: true,
            data_ptr: ptr,
            data_len: len,
            err_ptr: core::ptr::null_mut(),
            err_len: 0,
        }
    }

    fn from_err(err: String) -> Self {
        let (ptr, len) = into_raw_utf8(err);
        Self {
            ok: false,
            data_ptr: core::ptr::null_mut(),
            data_len: 0,
            err_ptr: ptr,
            err_len: len,
        }
    }
}

fn into_raw_utf8(s: String) -> (*mut u8, usize) {
    let boxed: Box<[u8]> = s.into_bytes().into_boxed_slice();
    let len = boxed.len();
    if len == 0 {
        return (core::ptr::null_mut(), 0);
    }
    let ptr = Box::into_raw(boxed) as *mut u8;
    (ptr, len)
}

unsafe fn free_raw_utf8(ptr: *mut u8, len: usize) {
    if !ptr.is_null() && len > 0 {
        let slice_ptr = core::ptr::slice_from_raw_parts_mut(ptr, len);
        // SAFETY: `ptr` and `len` were produced by `into_raw_utf8` from `Box<[u8]>`.
        unsafe {
            drop(Box::from_raw(slice_ptr));
        }
    }
}

unsafe fn read_utf8_arg<'a>(ptr: *const u8, len: usize, name: &str) -> Result<&'a str, String> {
    if len == 0 {
        return Ok("");
    }
    if ptr.is_null() {
        return Err(format!("{name}: null pointer with non-zero length ({len})"));
    }
    if len > MAX_FFI_INPUT_BYTES {
        return Err(format!("{name}: input length ({len}) exceeds limit"));
    }
    // SAFETY: Caller guarantees `ptr` is valid for `len` bytes for the duration of the FFI call.
    let bytes = unsafe { core::slice::from_raw_parts(ptr, len) };
    core::str::from_utf8(bytes).map_err(|_| format!("{name}: invalid UTF-8"))
}

fn run_ffi<F>(f: F) -> SpookyResult
where
    F: FnOnce() -> Result<String, String>,
{
    match catch_unwind(AssertUnwindSafe(f)) {
        Ok(Ok(data)) => SpookyResult::from_ok(data),
        Ok(Err(err)) => SpookyResult::from_err(err),
        Err(payload) => {
            let msg = if let Some(s) = payload.downcast_ref::<&str>() {
                format!("internal panic: {s}")
            } else if let Some(s) = payload.downcast_ref::<String>() {
                format!("internal panic: {s}")
            } else {
                String::from("internal panic")
            };
            SpookyResult::from_err(msg)
        }
    }
}

/// Releases buffers owned by a `SpookyResult`. Safe to call on empty/already-zeroed results.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_result_free(res: SpookyResult) {
    // SAFETY: Each pointer/len pair was allocated by `into_raw_utf8` (or is null/0).
    unsafe {
        free_raw_utf8(res.data_ptr, res.data_len);
        free_raw_utf8(res.err_ptr, res.err_len);
    }
}

/// Returns the `spooky-core` semantic version string.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_core_version() -> SpookyResult {
    run_ffi(|| Ok(SPOOKY_CORE_VERSION.to_string()))
}

/// Parses Ghost 6.80 Lexical JSON into canonical `SpookyDocument` wire JSON.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_parse_lexical(ptr: *const u8, len: usize) -> SpookyResult {
    run_ffi(|| {
        let lexical = unsafe { read_utf8_arg(ptr, len, "lexical_json")? };
        lifecycle::parse_lexical_document(lexical).map(|doc| doc.to_json())
    })
}

/// Serializes canonical `SpookyDocument` wire JSON back into Ghost 6.80 Lexical JSON.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_serialize_lexical(ptr: *const u8, len: usize) -> SpookyResult {
    run_ffi(|| {
        let doc_json = unsafe { read_utf8_arg(ptr, len, "doc_json")? };
        let doc = SpookyDocument::from_json(doc_json)?;
        Ok(lifecycle::serialize_lexical_document(&doc))
    })
}

/// Projects Ghost 6.80 Lexical JSON into `{ markdown, preservedCards }` JSON.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_lexical_to_markdown(ptr: *const u8, len: usize) -> SpookyResult {
    run_ffi(|| {
        let lexical = unsafe { read_utf8_arg(ptr, len, "lexical_json")? };
        let doc = lifecycle::parse_lexical_document(lexical)?;
        Ok(lifecycle::document_to_markdown(&doc).to_json())
    })
}

/// Converts Markdown + preserved cards JSON back into Ghost 6.80 Lexical JSON.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_markdown_to_lexical(
    md_ptr: *const u8,
    md_len: usize,
    cards_ptr: *const u8,
    cards_len: usize,
) -> SpookyResult {
    run_ffi(|| {
        let md = unsafe { read_utf8_arg(md_ptr, md_len, "markdown")? };
        let cards_json = unsafe { read_utf8_arg(cards_ptr, cards_len, "preserved_cards_json")? };
        let preserved = lifecycle::PreservedCard::parse_list_json(cards_json)?;
        let doc = lifecycle::markdown_to_document(md, &preserved);
        Ok(lifecycle::serialize_lexical_document(&doc))
    })
}

/// Single-pass post content bundle (`PostBundleInput` JSON -> `RenderedPostBundle` JSON).
#[unsafe(no_mangle)]
pub extern "C" fn spooky_render_post_bundle(input_ptr: *const u8, input_len: usize) -> SpookyResult {
    run_ffi(|| {
        let input_json = unsafe { read_utf8_arg(input_ptr, input_len, "input_json")? };
        let input = lifecycle::PostBundleInput::from_json(input_json)?;
        let bundle = lifecycle::render_post_bundle(input)?;
        Ok(bundle.to_json())
    })
}

/// Renders Ghost 6.80 Lexical JSON to `{ html, errors }` JSON.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_render_lexical_html(
    lexical_ptr: *const u8,
    lexical_len: usize,
    site_url_ptr: *const u8,
    site_url_len: usize,
) -> SpookyResult {
    run_ffi(|| {
        let lexical = unsafe { read_utf8_arg(lexical_ptr, lexical_len, "lexical_json")? };
        let site_url = unsafe { read_utf8_arg(site_url_ptr, site_url_len, "site_url")? };
        let doc = lifecycle::parse_lexical_document(lexical)?;
        Ok(lifecycle::render_document_html(&doc, site_url).to_json())
    })
}

/// Extracts a deduplicated JSON string array of media URLs from a Ghost Lexical JSON document.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_extract_media_urls(ptr: *const u8, len: usize) -> SpookyResult {
    run_ffi(|| {
        let lexical = unsafe { read_utf8_arg(ptr, len, "lexical_json")? };
        let urls = lifecycle::extract_media_urls(lexical)?;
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
    })
}

/// Safely rewrites URL prefixes across all JSON string values in a Lexical document.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_rewrite_document_urls(
    doc_ptr: *const u8,
    doc_len: usize,
    from_ptr: *const u8,
    from_len: usize,
    to_ptr: *const u8,
    to_len: usize,
) -> SpookyResult {
    run_ffi(|| {
        let doc = unsafe { read_utf8_arg(doc_ptr, doc_len, "lexical_json")? };
        let from_prefix = unsafe { read_utf8_arg(from_ptr, from_len, "from_prefix")? };
        let to_prefix = unsafe { read_utf8_arg(to_ptr, to_len, "to_prefix")? };
        lifecycle::rewrite_document_urls(doc, from_prefix, to_prefix)
    })
}

/// Performs deterministic block-level 3-way merge of Ghost Lexical JSON documents.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_merge_lexical_documents(
    base_ptr: *const u8,
    base_len: usize,
    local_ptr: *const u8,
    local_len: usize,
    remote_ptr: *const u8,
    remote_len: usize,
) -> SpookyResult {
    run_ffi(|| {
        let base = unsafe { read_utf8_arg(base_ptr, base_len, "base_json")? };
        let local = unsafe { read_utf8_arg(local_ptr, local_len, "local_json")? };
        let remote = unsafe { read_utf8_arg(remote_ptr, remote_len, "remote_json")? };
        lifecycle::merge_lexical_documents(base, local, remote).map(|r| r.to_json())
    })
}

/// Computes Ghost reading time in minutes (Latin + CJK aware) from HTML.
/// Returns 0 on null/invalid input; never panics.
#[unsafe(no_mangle)]
pub extern "C" fn spooky_reading_minutes(
    html_ptr: *const u8,
    html_len: usize,
    additional_images: u32,
) -> u32 {
    catch_unwind(AssertUnwindSafe(|| {
        let Ok(html_in) = (unsafe { read_utf8_arg(html_ptr, html_len, "html") }) else {
            return 0;
        };
        html::reading_minutes(html_in, additional_images)
    }))
    .unwrap_or(0)
}
