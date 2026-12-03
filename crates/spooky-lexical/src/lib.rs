//! Pure, stateless Lexical & Mobiledoc compute kernels for ghost-cf:
//! - `lexical_from_html`: HTML → Lexical JSON
//! - `render_mobiledoc`: Mobiledoc v0.3 JSON → HTML
//! - `render_lexical_full`: Complete Ghost 6.79.0 Lexical JSON → HTML with per-block error reporting
//! - `render_lexical_fast`: Same renderer returning `Option<String>` (`None` if invalid or has errors).

use std::borrow::Cow;

use spooky_html::{
    escape_html_attr, escape_html_basic, escape_html_text, kg_slugify, normalize_linkedom_html,
};
use spooky_json::{parse_json, push_i64, push_json_str, push_u64, JsonRef};
use spooky_koenig as cards;
use spooky_markdown::render_markdown_into;
use spooky_simd as simd;

// ===============================================================================================================
// 1. render_mobiledoc (src/lexical/index.ts)

#[inline]
fn mobiledoc_section_tag(raw: &str) -> Option<&'static str> {
    let b = raw.as_bytes();
    if b.is_empty() || b.len() > 10 {
        return None;
    }
    let mut lower = [0u8; 10];
    for (i, &c) in b.iter().enumerate() {
        lower[i] = c.to_ascii_lowercase();
    }
    match &lower[..b.len()] {
        b"p" => Some("p"),
        b"h1" => Some("h1"),
        b"h2" => Some("h2"),
        b"h3" => Some("h3"),
        b"h4" => Some("h4"),
        b"h5" => Some("h5"),
        b"h6" => Some("h6"),
        b"blockquote" => Some("blockquote"),
        _ => None,
    }
}

enum MarkupTag {
    Inline([u8; 16], u8),
    Heap(String),
}

impl MarkupTag {
    #[inline]
    fn from_ascii(raw: &str) -> Self {
        let b = raw.as_bytes();
        if b.len() <= 16 {
            let mut buf = [0u8; 16];
            for (i, &c) in b.iter().enumerate() {
                buf[i] = c.to_ascii_lowercase();
            }
            MarkupTag::Inline(buf, b.len() as u8)
        } else {
            MarkupTag::Heap(raw.to_ascii_lowercase())
        }
    }

    #[inline]
    fn as_str(&self) -> &str {
        match self {
            MarkupTag::Inline(buf, len) => {
                // Safe: caller validated all bytes are ASCII alphanumeric.
                unsafe { core::str::from_utf8_unchecked(&buf[..*len as usize]) }
            }
            MarkupTag::Heap(s) => s.as_str(),
        }
    }
}

pub fn render_mobiledoc(raw: &str) -> String {
    let Some(doc) = parse_json(raw) else {
        return String::new();
    };
    let root = doc.root();
    let markups = root.get("markups").and_then(|v| v.as_array());
    let cards = root.get("cards").and_then(|v| v.as_array());
    let Some(sections) = root.get("sections").and_then(|v| v.as_array()) else {
        return String::new();
    };

    let mut out = String::with_capacity(raw.len());
    for sec in sections {
        let Some(arr) = sec.as_array() else { continue };
        let Some(kind) = arr.first().and_then(|v| v.as_i64()) else {
            continue;
        };
        match kind {
            1 => {
                // Markup section: [1, tag, markers]
                let Some(tag_raw) = arr.get(1).and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(markers) = arr.get(2).and_then(|v| v.as_array()) else {
                    continue;
                };
                if let Some(tag) = mobiledoc_section_tag(tag_raw) {
                    out.push('<');
                    out.push_str(tag);
                    out.push('>');
                    render_mobiledoc_markers(markers, markups, &mut out);
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
            }
            3 => {
                // List section: [3, tag, items]
                let Some(tag_raw) = arr.get(1).and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(items) = arr.get(2).and_then(|v| v.as_array()) else {
                    continue;
                };
                let tag = if tag_raw.eq_ignore_ascii_case("ol") {
                    "ol"
                } else {
                    "ul"
                };
                out.push('<');
                out.push_str(tag);
                out.push('>');
                for li in items {
                    if let Some(li_markers) = li.as_array() {
                        out.push_str("<li>");
                        render_mobiledoc_markers(li_markers, markups, &mut out);
                        out.push_str("</li>");
                    }
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            10 => {
                // Card section: [10, cardIdx]
                let Some(idx) = arr.get(1).and_then(|v| v.as_u64()) else {
                    continue;
                };
                let Some(cards_arr) = cards else { continue };
                let Some(card) = cards_arr.get(idx as usize).and_then(|v| v.as_array()) else {
                    continue;
                };
                let Some(name) = card.first().and_then(|v| v.as_str()) else {
                    continue;
                };
                let payload = card.get(1);
                match name {
                    "html" => {
                        if let Some(h) = payload.and_then(|p| p.get("html")).and_then(|v| v.as_str())
                        {
                            out.push_str(h);
                        }
                    }
                    "hr" => out.push_str("<hr>"),
                    "paywall" => out.push_str("<!--members-only-->"),
                    "image" => {
                        if let Some(src) =
                            payload.and_then(|p| p.get("src")).and_then(|v| v.as_str())
                        {
                            out.push_str("<figure class=\"kg-card kg-image-card\"><img src=\"");
                            escape_html_basic(src, &mut out);
                            out.push_str("\" class=\"kg-image\"");
                            if let Some(alt) =
                                payload.and_then(|p| p.get("alt")).and_then(|v| v.as_str())
                            {
                                out.push_str(" alt=\"");
                                escape_html_basic(alt, &mut out);
                                out.push('"');
                            }
                            out.push('>');
                            if let Some(cap) =
                                payload.and_then(|p| p.get("caption")).and_then(|v| v.as_str())
                            {
                                if !cap.is_empty() {
                                    out.push_str("<figcaption>");
                                    out.push_str(cap);
                                    out.push_str("</figcaption>");
                                }
                            }
                            out.push_str("</figure>");
                        }
                    }
                    "code" => {
                        if let Some(code) =
                            payload.and_then(|p| p.get("code")).and_then(|v| v.as_str())
                        {
                            out.push_str("<pre><code");
                            if let Some(lang) = payload
                                .and_then(|p| p.get("language"))
                                .and_then(|v| v.as_str())
                            {
                                if !lang.is_empty() {
                                    out.push_str(" class=\"language-");
                                    escape_html_basic(lang, &mut out);
                                    out.push('"');
                                }
                            }
                            out.push('>');
                            escape_html_basic(code, &mut out);
                            out.push_str("</code></pre>");
                        }
                    }
                    "markdown" => {
                        if let Some(md) = payload
                            .and_then(|p| p.get("markdown"))
                            .and_then(|v| v.as_str())
                        {
                            out.push_str("<p>");
                            escape_html_basic(md, &mut out);
                            out.push_str("</p>");
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

fn render_mobiledoc_markers(
    markers: spooky_json::JsonArray<'_, '_>,
    markups: Option<spooky_json::JsonArray<'_, '_>>,
    out: &mut String,
) {
    let mut open_stack: Vec<MarkupTag> = Vec::with_capacity(4);
    for raw_marker in markers {
        let Some(arr) = raw_marker.as_array() else {
            continue;
        };
        if arr.len() < 4 {
            continue;
        }
        let mtype = arr.get(0).and_then(|v| v.as_i64()).unwrap_or(-1);
        if let (Some(open_idxs), Some(markups_arr)) =
            (arr.get(1).and_then(|v| v.as_array()), markups)
        {
            for idx_val in open_idxs {
                let Some(idx) = idx_val.as_u64() else {
                    continue;
                };
                let Some(m) = markups_arr.get(idx as usize).and_then(|v| v.as_array()) else {
                    continue;
                };
                let Some(tag_raw) = m.first().and_then(|v| v.as_str()) else {
                    continue;
                };
                if tag_raw.is_empty() || !tag_raw.bytes().all(|b| b.is_ascii_alphanumeric()) {
                    continue;
                }
                let tag = MarkupTag::from_ascii(tag_raw);
                let tag_s = tag.as_str();
                out.push('<');
                out.push_str(tag_s);
                if tag_s == "a" {
                    if let Some(attrs) = m.get(1).and_then(|v| v.as_array()) {
                        let mut k = 0;
                        while k + 1 < attrs.len() {
                            if attrs.get(k).and_then(|v| v.as_str()) == Some("href") {
                                if let Some(href) = attrs.get(k + 1).and_then(|v| v.as_str()) {
                                    out.push_str(" href=\"");
                                    escape_html_basic(href, out);
                                    out.push('"');
                                }
                            }
                            k += 2;
                        }
                    }
                }
                out.push('>');
                open_stack.push(tag);
            }
        }
        if mtype == 0 {
            if let Some(val) = arr.get(3).and_then(|v| v.as_str()) {
                escape_html_basic(val, out);
            }
        }
        let close_count = arr.get(2).and_then(|v| v.as_u64()).unwrap_or(0);
        for _ in 0..close_count {
            if let Some(tag) = open_stack.pop() {
                out.push_str("</");
                out.push_str(tag.as_str());
                out.push('>');
            }
        }
    }
    while let Some(tag) = open_stack.pop() {
        out.push_str("</");
        out.push_str(tag.as_str());
        out.push('>');
    }
}

// ===============================================================================================================
// 2. lexical_from_html (src/lexical/index.ts)

const FORMAT_BOLD: u32 = 1;
const FORMAT_ITALIC: u32 = 2;
const FORMAT_STRIKETHROUGH: u32 = 4;
const FORMAT_UNDERLINE: u32 = 8;
const FORMAT_CODE: u32 = 16;

#[inline]
fn eq_ci(a: &[u8], b_lower: &[u8]) -> bool {
    a.len() == b_lower.len()
        && a.iter()
            .zip(b_lower.iter())
            .all(|(x, y)| x.to_ascii_lowercase() == *y)
}

#[inline]
fn is_word_b(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn decode_lexical_entities(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first_amp) = simd::find_byte(bytes, b'&') else {
        return Cow::Borrowed(s);
    };
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    out.push_str(&s[..first_amp]);
    let mut i = first_amp;
    while i < n {
        if bytes[i] == b'&' {
            if let Some(semi_rel) = simd::find_byte(&bytes[i + 1..], b';') {
                let end = i + 1 + semi_rel;
                let body = &bytes[i + 1..end];
                if eq_ci(body, b"nbsp") {
                    out.push(' ');
                    i = end + 1;
                    continue;
                }
                if eq_ci(body, b"quot") {
                    out.push('"');
                    i = end + 1;
                    continue;
                }
                if eq_ci(body, b"apos") || body == b"#39" {
                    out.push('\'');
                    i = end + 1;
                    continue;
                }
                if eq_ci(body, b"lt") {
                    out.push('<');
                    i = end + 1;
                    continue;
                }
                if eq_ci(body, b"gt") {
                    out.push('>');
                    i = end + 1;
                    continue;
                }
                if eq_ci(body, b"amp") {
                    out.push('&');
                    i = end + 1;
                    continue;
                }
                if body.len() >= 2 && body[0] == b'#' {
                    if (body[1] == b'x' || body[1] == b'X')
                        && body.len() >= 3
                        && body[2..].iter().all(|b| b.is_ascii_hexdigit())
                    {
                        if let Ok(cp) = u32::from_str_radix(&s[i + 3..end], 16) {
                            if cp <= 0x10ffff {
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                }
                            }
                        }
                        i = end + 1;
                        continue;
                    } else if body[1..].iter().all(|b| b.is_ascii_digit()) {
                        if let Ok(cp) = s[i + 2..end].parse::<u32>() {
                            if cp <= 0x10ffff {
                                if let Some(ch) = char::from_u32(cp) {
                                    out.push(ch);
                                }
                            }
                        }
                        i = end + 1;
                        continue;
                    }
                }
            }
            out.push('&');
            i += 1;
        } else {
            let start = i;
            if let Some(rel) = simd::find_byte(&bytes[i + 1..], b'&') {
                i = i + 1 + rel;
                out.push_str(&s[start..i]);
            } else {
                out.push_str(&s[start..]);
                break;
            }
        }
    }
    Cow::Owned(out)
}

#[inline]
fn try_decode_lexical_entity_at(s: &str, bytes: &[u8], i: usize, out: &mut String) -> Option<usize> {
    let semi_rel = simd::find_byte(&bytes[i + 1..], b';')?;
    let end = i + 1 + semi_rel;
    let body = &bytes[i + 1..end];
    if eq_ci(body, b"nbsp") {
        out.push(' ');
        return Some(end + 1);
    }
    if eq_ci(body, b"quot") {
        out.push('"');
        return Some(end + 1);
    }
    if eq_ci(body, b"apos") || body == b"#39" {
        out.push('\'');
        return Some(end + 1);
    }
    if eq_ci(body, b"lt") {
        out.push('<');
        return Some(end + 1);
    }
    if eq_ci(body, b"gt") {
        out.push('>');
        return Some(end + 1);
    }
    if eq_ci(body, b"amp") {
        out.push('&');
        return Some(end + 1);
    }
    if body.len() >= 2 && body[0] == b'#' {
        if (body[1] == b'x' || body[1] == b'X')
            && body.len() >= 3
            && body[2..].iter().all(|b| b.is_ascii_hexdigit())
        {
            if let Ok(cp) = u32::from_str_radix(&s[i + 3..end], 16) {
                if cp <= 0x10ffff {
                    if let Some(ch) = char::from_u32(cp) {
                        out.push(ch);
                    }
                }
            }
            return Some(end + 1);
        } else if body[1..].iter().all(|b| b.is_ascii_digit()) {
            if let Ok(cp) = s[i + 2..end].parse::<u32>() {
                if cp <= 0x10ffff {
                    if let Some(ch) = char::from_u32(cp) {
                        out.push(ch);
                    }
                }
            }
            return Some(end + 1);
        }
    }
    None
}

/// Fused single-pass HTML tag stripping + lexical entity decoding (zero intermediate String!).
fn strip_tags_and_decode(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first) = simd::find_byte2(bytes, b'<', b'&') else {
        return Cow::Borrowed(s);
    };
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    if first > 0 {
        out.push_str(&s[..first]);
    }
    let mut i = first;
    while i < n {
        let b = bytes[i];
        if b == b'<' {
            if let Some(rel) = simd::find_byte(&bytes[i + 1..], b'>') {
                i = i + 1 + rel + 1;
                continue;
            }
            out.push('<');
            i += 1;
        } else if b == b'&' {
            if let Some(next_i) = try_decode_lexical_entity_at(s, bytes, i, &mut out) {
                i = next_i;
            } else {
                out.push('&');
                i += 1;
            }
        } else {
            let start = i;
            if let Some(rel) = simd::find_byte2(&bytes[i + 1..], b'<', b'&') {
                i = i + 1 + rel;
                out.push_str(&s[start..i]);
            } else {
                out.push_str(&s[start..]);
                break;
            }
        }
    }
    Cow::Owned(out)
}

/// Checks `/<(?:script|style|iframe|table|form|svg|video|audio|[a-z0-9]+\b[^>]*\bkg-)/i`.
fn has_complex_markup(trimmed: &str) -> bool {
    let bytes = trimmed.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i + 2 < n {
        let Some(rel) = simd::find_byte(&bytes[i..], b'<') else {
            return false;
        };
        i += rel;
        let name_start = i + 1;
        let mut p = name_start;
        while p < n && bytes[p].is_ascii_alphanumeric() {
            p += 1;
        }
        if p > name_start {
            let name = &bytes[name_start..p];
            let boundary = p == n || !is_word_b(bytes[p]);
            if boundary {
                if eq_ci(name, b"script")
                    || eq_ci(name, b"style")
                    || eq_ci(name, b"iframe")
                    || eq_ci(name, b"table")
                    || eq_ci(name, b"form")
                    || eq_ci(name, b"svg")
                    || eq_ci(name, b"video")
                    || eq_ci(name, b"audio")
                {
                    return true;
                }
                // Check for `\bkg-` inside tag attributes up to `>`
                let attr_end = simd::find_byte(&bytes[p..], b'>')
                    .map(|r| p + r)
                    .unwrap_or(n);
                let attrs = &bytes[p..attr_end];
                let mut k = 0;
                while k + 3 <= attrs.len() {
                    let Some(r) = simd::find_byte2(&attrs[k..], b'k', b'K') else {
                        break;
                    };
                    k += r;
                    if k + 3 <= attrs.len()
                        && (attrs[k + 1] | 0x20) == b'g'
                        && attrs[k + 2] == b'-'
                        && (k == 0 || !is_word_b(attrs[k - 1]))
                    {
                        return true;
                    }
                    k += 1;
                }
            }
        }
        i += 1;
    }
    false
}

/// Extracts quoted or unquoted attribute value (matching `/\battr\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+))/i`).
fn extract_attr<'a>(attrs: &'a str, name_lower: &[u8], allow_unquoted: bool) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let n = bytes.len();
    let t = name_lower.len();
    let first_lo = name_lower[0];
    let first_hi = first_lo ^ 0x20;
    let mut i = 0;
    while i + t < n {
        let Some(rel) = simd::find_byte2(&bytes[i..n - t], first_lo, first_hi) else {
            break;
        };
        i += rel;
        if eq_ci(&bytes[i..i + t], name_lower) && (i == 0 || !is_word_b(bytes[i - 1])) {
            let mut j = i + t;
            while j < n && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < n && bytes[j] == b'=' {
                j += 1;
                while j < n && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < n && (bytes[j] == b'"' || bytes[j] == b'\'') {
                    let q = bytes[j];
                    let vs = j + 1;
                    if let Some(rel_q) = simd::find_byte(&bytes[vs..], q) {
                        return Some(&attrs[vs..vs + rel_q]);
                    }
                } else if allow_unquoted && j < n {
                    let vs = j;
                    while j < n && !bytes[j].is_ascii_whitespace() && bytes[j] != b'>' {
                        j += 1;
                    }
                    if j > vs {
                        return Some(&attrs[vs..j]);
                    }
                }
            }
        }
        i += 1;
    }
    None
}

fn find_close_tag_ci(bytes: &[u8], from: usize, tag_lower: &[u8]) -> Option<(usize, usize)> {
    let n = bytes.len();
    let t = tag_lower.len();
    let mut i = from;
    while i + t + 3 <= n {
        let rel = simd::find_byte(&bytes[i..], b'<')?;
        i += rel;
        if i + t + 3 <= n
            && bytes[i + 1] == b'/'
            && eq_ci(&bytes[i + 2..i + 2 + t], tag_lower)
            && bytes[i + 2 + t] == b'>'
        {
            return Some((i, i + 3 + t));
        }
        i += 1;
    }
    None
}

fn push_text_node_json(out: &mut String, text: &str, format: u32, first: &mut bool) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push_str("{\"detail\":0,\"format\":");
    push_u64(out, format as u64);
    out.push_str(",\"mode\":\"normal\",\"style\":\"\",\"text\":");
    push_json_str(out, text);
    out.push_str(",\"type\":\"extended-text\",\"version\":1}");
}

fn emit_inline_nodes_json(inner_html: &str, format: u32, out: &mut String, first: &mut bool) {
    let bytes = inner_html.as_bytes();
    let n = bytes.len();
    let mut last = 0usize;
    let mut i = 0usize;

    while i < n {
        let Some(rel) = simd::find_byte(&bytes[i..], b'<') else {
            break;
        };
        let lt = i + rel;
        let name_start = lt + 1;
        let mut p = name_start;
        while p < n && bytes[p].is_ascii_alphabetic() {
            p += 1;
        }
        let name = &bytes[name_start..p];
        let boundary = p < n && !is_word_b(bytes[p]);

        // Check `<br\s*/?>`
        if eq_ci(name, b"br") && boundary {
            if let Some(gt_rel) = simd::find_byte(&bytes[p..], b'>') {
                let tail = &bytes[p..p + gt_rel];
                let mut k = 0;
                while k < tail.len() && tail[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < tail.len() && tail[k] == b'/' {
                    k += 1;
                }
                if k == tail.len() {
                    if lt > last {
                        let chunk = strip_tags_and_decode(&inner_html[last..lt]);
                        if !chunk.is_empty() {
                            push_text_node_json(out, &chunk, format, first);
                        }
                    }
                    if !*first {
                        out.push(',');
                    }
                    *first = false;
                    out.push_str("{\"type\":\"linebreak\",\"version\":1}");
                    last = p + gt_rel + 1;
                    i = last;
                    continue;
                }
            }
        }

        // Check inline container tags: strong|b|em|i|code|s|del|u|a|br with closing tag
        let matched_tag: Option<&[u8]> = if boundary {
            match name.len() {
                1 => match name[0] | 0x20 {
                    b'b' => Some(b"b"),
                    b'i' => Some(b"i"),
                    b's' => Some(b"s"),
                    b'u' => Some(b"u"),
                    b'a' => Some(b"a"),
                    _ => None,
                },
                2 => {
                    if eq_ci(name, b"em") {
                        Some(b"em")
                    } else if eq_ci(name, b"br") {
                        Some(b"br")
                    } else {
                        None
                    }
                }
                3 if eq_ci(name, b"del") => Some(b"del"),
                4 if eq_ci(name, b"code") => Some(b"code"),
                6 if eq_ci(name, b"strong") => Some(b"strong"),
                _ => None,
            }
        } else {
            None
        };

        if let Some(tag) = matched_tag {
            if let Some(gt_rel) = simd::find_byte(&bytes[p..], b'>') {
                let attrs = &inner_html[p..p + gt_rel];
                let body_start = p + gt_rel + 1;
                if let Some((body_end, close_end)) = find_close_tag_ci(bytes, body_start, tag) {
                    if lt > last {
                        let chunk = strip_tags_and_decode(&inner_html[last..lt]);
                        if !chunk.is_empty() {
                            push_text_node_json(out, &chunk, format, first);
                        }
                    }
                    let body = &inner_html[body_start..body_end];
                    if tag == b"br" {
                        if !*first {
                            out.push(',');
                        }
                        *first = false;
                        out.push_str("{\"type\":\"linebreak\",\"version\":1}");
                    } else if tag == b"a" {
                        let url = extract_attr(attrs, b"href", true)
                            .map(decode_lexical_entities)
                            .unwrap_or(Cow::Borrowed(""));
                        if !*first {
                            out.push(',');
                        }
                        *first = false;
                        out.push_str("{\"type\":\"link\",\"version\":1,\"url\":");
                        push_json_str(out, &url);
                        out.push_str(",\"rel\":null,\"target\":null,\"title\":null,\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[");
                        let mut child_first = true;
                        emit_inline_nodes_json(body, format, out, &mut child_first);
                        out.push_str("]}");
                    } else {
                        let bit = match tag {
                            b"strong" | b"b" => FORMAT_BOLD,
                            b"em" | b"i" => FORMAT_ITALIC,
                            b"s" | b"del" => FORMAT_STRIKETHROUGH,
                            b"u" => FORMAT_UNDERLINE,
                            b"code" => FORMAT_CODE,
                            _ => 0,
                        };
                        emit_inline_nodes_json(body, format | bit, out, first);
                    }
                    last = close_end;
                    i = close_end;
                    continue;
                }
            }
        }
        i = lt + 1;
    }

    if last < n {
        let tail = strip_tags_and_decode(&inner_html[last..]);
        if !tail.is_empty() {
            push_text_node_json(out, &tail, format, first);
        }
    }
}

fn emit_paragraph_json(inner_html: &str, out: &mut String, first: &mut bool) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push_str(
        "{\"type\":\"paragraph\",\"version\":1,\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[",
    );
    let mut cfirst = true;
    emit_inline_nodes_json(inner_html, 0, out, &mut cfirst);
    out.push_str("]}");
}

fn emit_image_json(src: &str, alt: &str, caption: &str, out: &mut String, first: &mut bool) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push_str("{\"type\":\"image\",\"version\":1,\"src\":");
    push_json_str(out, src);
    out.push_str(",\"alt\":");
    push_json_str(out, alt);
    out.push_str(",\"title\":\"\",\"caption\":");
    push_json_str(out, caption);
    out.push_str(",\"cardWidth\":\"regular\",\"width\":null,\"height\":null}");
}

fn emit_html_card_json(html: &str, out: &mut String, first: &mut bool) {
    if !*first {
        out.push(',');
    }
    *first = false;
    out.push_str("{\"type\":\"html\",\"version\":1,\"html\":");
    push_json_str(out, html);
    out.push('}');
}

/// Converts standard Ghost HTML into structured Lexical JSON matching `src/lexical/index.ts:lexicalFromHtml`.
pub fn lexical_from_html(html: &str) -> String {
    let trimmed = html.trim();
    if trimmed.is_empty() {
        return "{\"root\":{\"children\":[],\"direction\":null,\"format\":\"\",\"indent\":0,\"type\":\"root\",\"version\":1}}".to_string();
    }
    if has_complex_markup(trimmed) {
        let mut out = String::with_capacity(html.len() + 128);
        out.push_str("{\"root\":{\"children\":[{\"type\":\"html\",\"version\":1,\"html\":");
        push_json_str(&mut out, html);
        out.push_str("}],\"direction\":null,\"format\":\"\",\"indent\":0,\"type\":\"root\",\"version\":1}}");
        return out;
    }

    let bytes = trimmed.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n * 3);
    out.push_str("{\"root\":{\"children\":[");
    let mut first = true;
    let mut last = 0usize;
    let mut i = 0usize;

    while i < n {
        let Some(rel) = simd::find_byte(&bytes[i..], b'<') else {
            break;
        };
        let lt = i + rel;
        let name_start = lt + 1;
        let mut p = name_start;
        while p < n && bytes[p].is_ascii_alphanumeric() {
            p += 1;
        }
        let name = &bytes[name_start..p];
        let boundary = p < n && !is_word_b(bytes[p]);

        // `<hr\s*/?>`
        if eq_ci(name, b"hr") && boundary {
            if let Some(gt_rel) = simd::find_byte(&bytes[p..], b'>') {
                let tail = &bytes[p..p + gt_rel];
                let mut k = 0;
                while k < tail.len() && tail[k].is_ascii_whitespace() {
                    k += 1;
                }
                if k < tail.len() && tail[k] == b'/' {
                    k += 1;
                }
                if k == tail.len() {
                    emit_between(trimmed, last, lt, &mut out, &mut first);
                    if !first {
                        out.push(',');
                    }
                    first = false;
                    out.push_str("{\"type\":\"horizontalrule\",\"version\":1}");
                    last = p + gt_rel + 1;
                    i = last;
                    continue;
                }
            }
        }

        // `<img\b([^>]*)/?>`
        if eq_ci(name, b"img") && boundary {
            if let Some(gt_rel) = simd::find_byte(&bytes[p..], b'>') {
                emit_between(trimmed, last, lt, &mut out, &mut first);
                let attrs =
                    trimmed[p..p + gt_rel].strip_suffix('/').unwrap_or(&trimmed[p..p + gt_rel]);
                let url = extract_attr(attrs, b"src", false)
                    .map(decode_lexical_entities)
                    .unwrap_or(Cow::Borrowed(""));
                if !url.is_empty() {
                    let alt = extract_attr(attrs, b"alt", false)
                        .map(decode_lexical_entities)
                        .unwrap_or(Cow::Borrowed(""));
                    emit_image_json(&url, &alt, "", &mut out, &mut first);
                }
                last = p + gt_rel + 1;
                i = last;
                continue;
            }
        }

        // Block container tags: h1-h6 | p | blockquote | ul | ol | pre | figure
        let block_tag: Option<&[u8]> = if boundary {
            match name.len() {
                1 if eq_ci(name, b"p") => Some(b"p"),
                2 => {
                    if eq_ci(name, b"h1") {
                        Some(b"h1")
                    } else if eq_ci(name, b"h2") {
                        Some(b"h2")
                    } else if eq_ci(name, b"h3") {
                        Some(b"h3")
                    } else if eq_ci(name, b"h4") {
                        Some(b"h4")
                    } else if eq_ci(name, b"h5") {
                        Some(b"h5")
                    } else if eq_ci(name, b"h6") {
                        Some(b"h6")
                    } else if eq_ci(name, b"ul") {
                        Some(b"ul")
                    } else if eq_ci(name, b"ol") {
                        Some(b"ol")
                    } else {
                        None
                    }
                }
                3 if eq_ci(name, b"pre") => Some(b"pre"),
                6 if eq_ci(name, b"figure") => Some(b"figure"),
                10 if eq_ci(name, b"blockquote") => Some(b"blockquote"),
                _ => None,
            }
        } else {
            None
        };

        if let Some(tag) = block_tag {
            if let Some(gt_rel) = simd::find_byte(&bytes[p..], b'>') {
                let body_start = p + gt_rel + 1;
                if let Some((body_end, close_end)) = find_close_tag_ci(bytes, body_start, tag) {
                    emit_between(trimmed, last, lt, &mut out, &mut first);
                    let body = &trimmed[body_start..body_end];
                    let full = &trimmed[lt..close_end];
                    match tag {
                        b"h1" | b"h2" | b"h3" | b"h4" | b"h5" | b"h6" => {
                            if !first {
                                out.push(',');
                            }
                            first = false;
                            let tag_s = std::str::from_utf8(tag).unwrap();
                            out.push_str(
                                "{\"type\":\"extended-heading\",\"version\":1,\"tag\":\"",
                            );
                            out.push_str(tag_s);
                            out.push_str(
                                "\",\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[",
                            );
                            let mut cfirst = true;
                            emit_inline_nodes_json(body, 0, &mut out, &mut cfirst);
                            out.push_str("]}");
                        }
                        b"p" => {
                            emit_paragraph_json(body, &mut out, &mut first);
                        }
                        b"blockquote" => {
                            let inner = unwrap_single_p(body);
                            if !first {
                                out.push(',');
                            }
                            first = false;
                            out.push_str("{\"type\":\"extended-quote\",\"version\":1,\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[");
                            let mut cfirst = true;
                            emit_inline_nodes_json(inner, 0, &mut out, &mut cfirst);
                            out.push_str("]}");
                        }
                        b"ul" | b"ol" => {
                            let mut items: Vec<&str> = Vec::with_capacity(8);
                            let bb = body.as_bytes();
                            let mut bi = 0;
                            while bi < bb.len() {
                                let Some(r) = simd::find_byte(&bb[bi..], b'<') else {
                                    break;
                                };
                                let l = bi + r;
                                if l + 3 <= bb.len()
                                    && eq_ci(&bb[l + 1..l + 3], b"li")
                                    && (l + 3 == bb.len() || !is_word_b(bb[l + 3]))
                                {
                                    if let Some(gr) = simd::find_byte(&bb[l + 3..], b'>') {
                                        let bs = l + 3 + gr + 1;
                                        if let Some((be, ce)) = find_close_tag_ci(bb, bs, b"li") {
                                            items.push(&body[bs..be]);
                                            bi = ce;
                                            continue;
                                        }
                                    }
                                }
                                bi = l + 1;
                            }
                            if !items.is_empty() {
                                if !first {
                                    out.push(',');
                                }
                                first = false;
                                let list_type = if tag == b"ol" { "number" } else { "bullet" };
                                let tag_s = if tag == b"ol" { "ol" } else { "ul" };
                                out.push_str("{\"type\":\"list\",\"version\":1,\"listType\":\"");
                                out.push_str(list_type);
                                out.push_str("\",\"start\":1,\"tag\":\"");
                                out.push_str(tag_s);
                                out.push_str("\",\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[");
                                for (idx, item) in items.iter().enumerate() {
                                    if idx > 0 {
                                        out.push(',');
                                    }
                                    out.push_str("{\"type\":\"listitem\",\"version\":1,\"value\":");
                                    push_u64(&mut out, (idx + 1) as u64);
                                    out.push_str(",\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"children\":[");
                                    let mut cfirst = true;
                                    emit_inline_nodes_json(item, 0, &mut out, &mut cfirst);
                                    out.push_str("]}");
                                }
                                out.push_str("]}");
                            }
                        }
                        b"pre" => {
                            let (lang, raw_code) = extract_pre_code(body);
                            let code = decode_lexical_entities(raw_code);
                            if !first {
                                out.push(',');
                            }
                            first = false;
                            out.push_str("{\"type\":\"codeblock\",\"version\":1,\"code\":");
                            push_json_str(&mut out, &code);
                            out.push_str(",\"language\":");
                            push_json_str(&mut out, lang);
                            out.push_str(",\"caption\":\"\"}");
                        }
                        b"figure" => {
                            let img_attrs = find_first_tag_attrs(body, b"img");
                            let url = img_attrs
                                .and_then(|a| extract_attr(a, b"src", false))
                                .map(decode_lexical_entities)
                                .unwrap_or(Cow::Borrowed(""));
                            if !url.is_empty() {
                                let alt = img_attrs
                                    .and_then(|a| extract_attr(a, b"alt", false))
                                    .map(decode_lexical_entities)
                                    .unwrap_or(Cow::Borrowed(""));
                                let cap = find_first_tag_body(body, b"figcaption")
                                    .map(|c| c.trim())
                                    .unwrap_or("");
                                emit_image_json(&url, &alt, cap, &mut out, &mut first);
                            } else {
                                emit_html_card_json(full, &mut out, &mut first);
                            }
                        }
                        _ => {}
                    }
                    last = close_end;
                    i = close_end;
                    continue;
                }
            }
        }

        i = lt + 1;
    }

    emit_between(trimmed, last, n, &mut out, &mut first);

    if first {
        emit_html_card_json(html, &mut out, &mut first);
    }
    out.push_str(
        "],\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"type\":\"root\",\"version\":1}}",
    );
    out
}

fn emit_between(trimmed: &str, start: usize, end: usize, out: &mut String, first: &mut bool) {
    if start >= end {
        return;
    }
    let between = trimmed[start..end].trim();
    if !between.is_empty() {
        let plain = strip_tags_and_decode(between);
        if !plain.trim().is_empty() {
            emit_paragraph_json(between, out, first);
        }
    }
}

/// Unwraps `^<p[^>]*>([\s\S]*)</p>$` (case-insensitive) matching JS blockquote handling.
fn unwrap_single_p(body: &str) -> &str {
    let b = body.as_bytes();
    if b.len() >= 7
        && b[0] == b'<'
        && (b[1] == b'p' || b[1] == b'P')
        && (b[2] == b'>' || b[2].is_ascii_whitespace() || b[2] == b'/')
    {
        if let Some(gt) = simd::find_byte(&b[2..], b'>') {
            let start = 2 + gt + 1;
            if b.len() >= start + 4 && eq_ci(&b[b.len() - 4..], b"</p>") {
                return &body[start..b.len() - 4];
            }
        }
    }
    body
}

fn extract_pre_code(body: &str) -> (&str, &str) {
    let bytes = body.as_bytes();
    let n = bytes.len();
    let mut i = 0;
    while i + 5 < n {
        let Some(r) = simd::find_byte(&bytes[i..], b'<') else {
            break;
        };
        let l = i + r;
        if l + 5 <= n
            && eq_ci(&bytes[l + 1..l + 5], b"code")
            && (l + 5 == n || !is_word_b(bytes[l + 5]))
        {
            if let Some(gr) = simd::find_byte(&bytes[l + 5..], b'>') {
                let attrs = &body[l + 5..l + 5 + gr];
                let bs = l + 5 + gr + 1;
                if let Some((be, _)) = find_close_tag_ci(bytes, bs, b"code") {
                    let lang = extract_language_class(attrs).unwrap_or("");
                    return (lang, &body[bs..be]);
                }
            }
        }
        i = l + 1;
    }
    ("", body)
}

fn extract_language_class(attrs: &str) -> Option<&str> {
    let b = attrs.as_bytes();
    let n = b.len();
    let mut i = 0;
    while i + 9 < n {
        let Some(rel) = simd::find_byte2(&b[i..n - 9], b'l', b'L') else {
            break;
        };
        i += rel;
        if eq_ci(&b[i..i + 9], b"language-") && (i == 0 || !is_word_b(b[i - 1])) {
            let start = i + 9;
            let mut end = start;
            while end < n && (b[end].is_ascii_alphanumeric() || b[end] == b'_' || b[end] == b'-') {
                end += 1;
            }
            if end > start {
                return Some(&attrs[start..end]);
            }
        }
        i += 1;
    }
    None
}

fn find_first_tag_attrs<'a>(body: &'a str, tag_lower: &[u8]) -> Option<&'a str> {
    let b = body.as_bytes();
    let n = b.len();
    let t = tag_lower.len();
    let mut i = 0;
    while i + t + 1 < n {
        let r = simd::find_byte(&b[i..], b'<')?;
        let l = i + r;
        if l + 1 + t <= n
            && eq_ci(&b[l + 1..l + 1 + t], tag_lower)
            && (l + 1 + t == n || !is_word_b(b[l + 1 + t]))
        {
            if let Some(gr) = simd::find_byte(&b[l + 1 + t..], b'>') {
                let raw = &body[l + 1 + t..l + 1 + t + gr];
                return Some(raw.strip_suffix('/').unwrap_or(raw));
            }
        }
        i = l + 1;
    }
    None
}

fn find_first_tag_body<'a>(body: &'a str, tag_lower: &[u8]) -> Option<&'a str> {
    let b = body.as_bytes();
    let n = b.len();
    let t = tag_lower.len();
    let mut i = 0;
    while i + t + 2 < n {
        let r = simd::find_byte(&b[i..], b'<')?;
        let l = i + r;
        if l + 1 + t <= n
            && eq_ci(&b[l + 1..l + 1 + t], tag_lower)
            && (l + 1 + t == n || !is_word_b(b[l + 1 + t]))
        {
            if let Some(gr) = simd::find_byte(&b[l + 1 + t..], b'>') {
                let bs = l + 1 + t + gr + 1;
                if let Some((be, _)) = find_close_tag_ci(b, bs, tag_lower) {
                    return Some(&body[bs..be]);
                }
            }
        }
        i = l + 1;
    }
    None
}

// ===============================================================================================================
// 3. render_lexical_full / render_lexical_fast (Full Ghost 6.79.0 parity Lexical JSON → HTML)

const FORMAT_BITS: [u32; 8] = [1, 2, 4, 8, 16, 32, 64, 128];
const FORMAT_TAGS: [&str; 8] = ["strong", "em", "s", "u", "code", "sub", "sup", "mark"];

#[inline]
fn format_tag_for_bit(bit: u32) -> &'static str {
    let idx = bit.trailing_zeros() as usize;
    FORMAT_TAGS.get(idx).copied().unwrap_or("")
}

#[inline]
fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

struct LexicalCtx<'a> {
    site_url: &'a str,
    used_ids: Vec<(u64, String, u32)>,
    plain_buf: String,
    slug_tmp: String,
    id_buf: String,
    last_error: Option<String>,
}

impl<'a> LexicalCtx<'a> {
    #[inline]
    fn new(site_url: &'a str) -> Self {
        Self {
            site_url,
            used_ids: Vec::new(),
            plain_buf: String::new(),
            slug_tmp: String::new(),
            id_buf: String::new(),
            last_error: None,
        }
    }

    #[inline]
    fn write_heading_id(&mut self, out: &mut String) {
        kg_slugify(&self.plain_buf, &mut self.slug_tmp, &mut self.id_buf);
        let h = fnv1a_64(self.id_buf.as_bytes());
        for (eh, existing, count) in &mut self.used_ids {
            if *eh == h && existing == &self.id_buf {
                escape_html_attr(&self.id_buf, out);
                out.push('-');
                push_u64(out, *count as u64);
                *count += 1;
                return;
            }
        }
        escape_html_attr(&self.id_buf, out);
        self.used_ids.push((h, self.id_buf.clone(), 1));
    }

    #[inline]
    fn fail(&mut self, msg: String) -> Option<()> {
        if self.last_error.is_none() {
            self.last_error = Some(msg);
        }
        None
    }
}

/// Collects plain text content of a Lexical element node (matching `node.getTextContent()`).
fn collect_text_content(
    node: JsonRef<'_, '_>,
    out: &mut String,
    err: &mut Option<String>,
) -> Option<()> {
    let Some(obj) = node.as_object() else {
        if err.is_none() {
            *err = Some(String::from("invalid inline node (missing type)"));
        }
        return None;
    };
    let mut ntype: Option<&str> = None;
    let mut text: Option<&str> = None;
    let mut children: Option<spooky_json::JsonArray<'_, '_>> = None;
    for (k, v) in obj.iter() {
        match k {
            "type" => ntype = v.as_str(),
            "text" => text = v.as_str(),
            "children" => children = v.as_array(),
            _ => {}
        }
    }
    let Some(ntype) = ntype else {
        if err.is_none() {
            *err = Some(String::from("invalid inline node (missing type)"));
        }
        return None;
    };
    match ntype {
        "extended-text" | "text" | "tk" | "tab" => {
            let default_t = if ntype == "tab" { "\t" } else { "" };
            out.push_str(text.unwrap_or(default_t));
            Some(())
        }
        "zwnj" | "at-link" | "at-link-search" => Some(()),
        "linebreak" => {
            out.push('\n');
            Some(())
        }
        "paragraph" | "extended-heading" | "heading" | "extended-quote" | "quote" | "aside"
        | "link" | "listitem" | "list" => {
            if let Some(children) = children {
                for child in children {
                    collect_text_content(child, out, err)?;
                }
            }
            Some(())
        }
        _ => {
            if err.is_none() {
                *err = Some(format!("unknown node type: {ntype}"));
            }
            None
        }
    }
}

/// Returns `Some(true)` iff all text content inside `node` is whitespace, without allocating.
fn is_node_text_whitespace(node: JsonRef<'_, '_>) -> Option<bool> {
    let ntype = node.get("type")?.as_str()?;
    match ntype {
        "extended-text" | "text" | "tk" | "tab" => {
            let default_t = if ntype == "tab" { "\t" } else { "" };
            let t = node.get("text").and_then(|v| v.as_str()).unwrap_or(default_t);
            if !t.trim().is_empty() {
                return Some(false);
            }
            Some(true)
        }
        "zwnj" | "at-link" | "at-link-search" | "linebreak" => Some(true),
        "paragraph" | "extended-heading" | "heading" | "extended-quote" | "quote" | "aside"
        | "link" | "listitem" | "list" => {
            if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
                for child in children {
                    if !is_node_text_whitespace(child)? {
                        return Some(false);
                    }
                }
            }
            Some(true)
        }
        _ => None,
    }
}

fn is_paragraph_empty(node: JsonRef<'_, '_>) -> Option<bool> {
    if node.get("type")?.as_str()? != "paragraph" {
        return Some(false);
    }
    is_node_text_whitespace(node)
}

#[derive(Clone, Copy)]
enum InlineItem<'d, 'a> {
    LineBreak,
    Link(JsonRef<'d, 'a>),
    Text { text: &'d str, format: u32 },
}

fn render_text_run<'d, 'a>(
    items: &[InlineItem<'d, 'a>],
    ctx: &mut LexicalCtx<'_>,
    out: &mut String,
) -> Option<()> {
    let mut open_formats = [0u32; 8];
    let mut open_len = 0usize;
    for (i, &item) in items.iter().enumerate() {
        match item {
            InlineItem::LineBreak => {
                out.push_str("<br>");
            }
            InlineItem::Link(link_node) => {
                let mut rel = "";
                let mut url = "";
                let mut children_opt = None;
                if let Some(lobj) = link_node.as_object() {
                    for (k, v) in lobj.iter() {
                        match k {
                            "rel" => rel = v.as_str().unwrap_or(""),
                            "url" => url = v.as_str().unwrap_or(""),
                            "children" => children_opt = v.as_array(),
                            _ => {}
                        }
                    }
                }
                out.push_str("<a");
                if !rel.is_empty() {
                    out.push_str(" rel=\"");
                    escape_html_attr(rel, out);
                    out.push('"');
                }
                if !url.is_empty() {
                    out.push_str(" href=\"");
                    escape_html_attr(url, out);
                    out.push('"');
                }
                out.push('>');
                if let Some(kids) = children_opt {
                    render_children_arr(kids, ctx, out)?;
                }
                out.push_str("</a>");
            }
            InlineItem::Text { text, format } => {
                if format == 0 {
                    escape_html_text(text, out);
                    continue;
                }
                let mut to_open = [0u32; 8];
                let mut to_open_len = 0usize;
                for &bit in &FORMAT_BITS {
                    if (format & bit) != 0 && !open_formats[..open_len].contains(&bit) {
                        to_open[to_open_len] = bit;
                        to_open_len += 1;
                    }
                }
                let remaining = &items[i + 1..];
                let next_link = remaining
                    .iter()
                    .position(|it| matches!(it, InlineItem::Link(_)))
                    .unwrap_or(remaining.len());
                let slice_before_link = &remaining[..next_link];

                if to_open_len > 1 {
                    // Inline 6-line stable insertion sort on `<= 8` format bits (drops `driftsort` from WASM!).
                    let mut keys = [usize::MAX; 8];
                    for idx in 0..to_open_len {
                        let bit = to_open[idx];
                        let mut text_idx = 0usize;
                        for it in slice_before_link {
                            if let InlineItem::Text { format: f, .. } = *it {
                                if (f & bit) != 0 {
                                    keys[idx] = text_idx;
                                    break;
                                }
                                text_idx += 1;
                            }
                        }
                    }
                    for a in 1..to_open_len {
                        let kb = to_open[a];
                        let kk = keys[a];
                        let mut b = a;
                        while b > 0 && keys[b - 1] > kk {
                            to_open[b] = to_open[b - 1];
                            keys[b] = keys[b - 1];
                            b -= 1;
                        }
                        to_open[b] = kb;
                        keys[b] = kk;
                    }
                }

                for &bit in &to_open[..to_open_len] {
                    let tag = format_tag_for_bit(bit);
                    if tag.is_empty() {
                        return None;
                    }
                    out.push('<');
                    out.push_str(tag);
                    out.push('>');
                    open_formats[open_len] = bit;
                    open_len += 1;
                }

                escape_html_text(text, out);

                let next_node = remaining
                    .iter()
                    .find(|it| matches!(it, InlineItem::Text { .. } | InlineItem::Link(_)));
                let first_to_close = open_formats[..open_len].iter().position(|&bit| match next_node {
                    None | Some(InlineItem::Link(_)) => true,
                    Some(InlineItem::Text { format: nf, .. }) => (*nf & bit) == 0,
                    Some(InlineItem::LineBreak) => false,
                });
                if let Some(idx) = first_to_close {
                    while open_len > idx {
                        open_len -= 1;
                        let tag = format_tag_for_bit(open_formats[open_len]);
                        if tag.is_empty() {
                            return None;
                        }
                        out.push_str("</");
                        out.push_str(tag);
                        out.push('>');
                    }
                }
            }
        }
    }
    while open_len > 0 {
        open_len -= 1;
        let tag = format_tag_for_bit(open_formats[open_len]);
        if tag.is_empty() {
            return None;
        }
        out.push_str("</");
        out.push_str(tag);
        out.push('>');
    }
    Some(())
}

struct InlineRunBuf<'d, 'a> {
    inline: [InlineItem<'d, 'a>; 16],
    len: usize,
    overflow: Vec<InlineItem<'d, 'a>>,
}

impl<'d, 'a> InlineRunBuf<'d, 'a> {
    #[inline]
    fn new() -> Self {
        Self {
            inline: [InlineItem::LineBreak; 16],
            len: 0,
            overflow: Vec::new(),
        }
    }

    #[inline]
    fn is_empty(&self) -> bool {
        self.len == 0 && self.overflow.is_empty()
    }

    #[inline]
    fn push(&mut self, item: InlineItem<'d, 'a>) {
        if self.overflow.is_empty() && self.len < 16 {
            self.inline[self.len] = item;
            self.len += 1;
        } else {
            if self.overflow.is_empty() {
                self.overflow.extend_from_slice(&self.inline[..self.len]);
            }
            self.overflow.push(item);
        }
    }

    #[inline]
    fn as_slice(&self) -> &[InlineItem<'d, 'a>] {
        if !self.overflow.is_empty() {
            &self.overflow
        } else {
            &self.inline[..self.len]
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.len = 0;
        self.overflow.clear();
    }
}

#[inline]
fn render_children<'d, 'a>(
    node: JsonRef<'d, 'a>,
    ctx: &mut LexicalCtx<'_>,
    out: &mut String,
) -> Option<()> {
    let Some(children) = node.get("children").and_then(|v| v.as_array()) else {
        return Some(());
    };
    render_children_arr(children, ctx, out)
}

fn render_children_arr<'d, 'a>(
    children: spooky_json::JsonArray<'d, 'a>,
    ctx: &mut LexicalCtx<'_>,
    out: &mut String,
) -> Option<()> {
    // Fast path for the super-common single unformatted text child (headings & plain paragraphs).
    if children.len() == 1 {
        if let Some(child) = children.first() {
            if let Some(cobj) = child.as_object() {
                let mut ntype: Option<&str> = None;
                let mut text: Option<&str> = None;
                let mut format: u32 = 0;
                for (k, v) in cobj.iter() {
                    match k {
                        "type" => ntype = v.as_str(),
                        "text" => text = v.as_str(),
                        "format" => format = (v.as_u64().unwrap_or(0) as u32) & 0xff,
                        _ => {}
                    }
                }
                if let Some(nt) = ntype {
                    if matches!(nt, "extended-text" | "text" | "tk" | "tab") && format == 0 {
                        let default_t = if nt == "tab" { "\t" } else { "" };
                        escape_html_text(text.unwrap_or(default_t), out);
                        return Some(());
                    }
                }
            }
        }
    }

    let mut run = InlineRunBuf::new();
    for child in children {
        let Some(cobj) = child.as_object() else {
            return ctx.fail(String::from("invalid inline node (missing type)"));
        };
        let mut ntype: Option<&str> = None;
        let mut text: Option<&str> = None;
        let mut format: u32 = 0;
        let mut grand_children: Option<spooky_json::JsonArray<'d, 'a>> = None;
        for (k, v) in cobj.iter() {
            match k {
                "type" => ntype = v.as_str(),
                "text" => text = v.as_str(),
                "format" => format = (v.as_u64().unwrap_or(0) as u32) & 0xff,
                "children" => grand_children = v.as_array(),
                _ => {}
            }
        }
        let Some(ntype) = ntype else {
            return ctx.fail(String::from("invalid inline node (missing type)"));
        };
        match ntype {
            "extended-text" | "text" | "tk" | "tab" => {
                let default_t = if ntype == "tab" { "\t" } else { "" };
                run.push(InlineItem::Text {
                    text: text.unwrap_or(default_t),
                    format,
                });
            }
            "zwnj" | "at-link" | "at-link-search" => {}
            "linebreak" => {
                run.push(InlineItem::LineBreak);
            }
            "link" => {
                run.push(InlineItem::Link(child));
            }
            "paragraph" | "extended-heading" | "heading" | "extended-quote" | "quote"
            | "aside" | "list" | "listitem" => {
                if !run.is_empty() {
                    render_text_run(run.as_slice(), ctx, out)?;
                    run.clear();
                }
                if let Some(gc) = grand_children {
                    render_children_arr(gc, ctx, out)?;
                }
            }
            _ => return ctx.fail(format!("unknown node type: {ntype}")),
        }
    }
    if !run.is_empty() {
        render_text_run(run.as_slice(), ctx, out)?;
    }
    Some(())
}

fn render_list(
    node: JsonRef<'_, '_>,
    ctx: &mut LexicalCtx<'_>,
    out: &mut String,
) -> Option<()> {
    let tag = node
        .get("tag")
        .and_then(|v| v.as_str())
        .unwrap_or("ul");
    if tag != "ul" && tag != "ol" {
        return ctx.fail(format!("invalid list tag: {tag}"));
    }
    let start = node.get("start").and_then(|v| v.as_i64()).unwrap_or(1);
    out.push('<');
    out.push_str(tag);
    if start != 1 {
        out.push_str(" start=\"");
        push_i64(out, start);
        out.push('"');
    }
    out.push('>');

    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        let mut li_open = false;
        for child in children {
            if child.get("type").and_then(|v| v.as_str()) != Some("listitem") {
                continue;
            }
            if let Some(list_children) = child.get("children").and_then(|v| v.as_array()) {
                if let Some(first) = list_children.first() {
                    if first.get("type").and_then(|v| v.as_str()) == Some("list") {
                        render_list(first, ctx, out)?;
                        if li_open {
                            out.push_str("</li>");
                            li_open = false;
                        }
                        continue;
                    }
                }
            }
            if li_open {
                out.push_str("</li>");
            }
            out.push_str("<li>");
            render_children(child, ctx, out)?;
            li_open = true;
        }
        if li_open {
            out.push_str("</li>");
        }
    }

    out.push_str("</");
    out.push_str(tag);
    out.push('>');
    Some(())
}

fn render_top_level(
    node: JsonRef<'_, '_>,
    ctx: &mut LexicalCtx<'_>,
    out: &mut String,
) -> Option<()> {
    let Some(obj) = node.as_object() else {
        return ctx.fail(String::from("invalid node (missing type)"));
    };
    let mut ntype: Option<&str> = None;
    let mut tag_opt: Option<&str> = None;
    let mut children_opt: Option<spooky_json::JsonArray<'_, '_>> = None;
    for (k, v) in obj.iter() {
        match k {
            "type" => ntype = v.as_str(),
            "tag" => tag_opt = v.as_str(),
            "children" => children_opt = v.as_array(),
            _ => {}
        }
    }
    let Some(ntype) = ntype else {
        return ctx.fail(String::from("invalid node (missing type)"));
    };
    match ntype {
        "paragraph" => {
            out.push_str("<p>");
            if let Some(kids) = children_opt {
                render_children_arr(kids, ctx, out)?;
            }
            out.push_str("</p>");
            Some(())
        }
        "extended-heading" | "heading" => {
            let raw_tag = tag_opt.unwrap_or("h2");
            let tag = if raw_tag.len() >= 2
                && raw_tag.starts_with('h')
                && raw_tag[1..].bytes().all(|b| b.is_ascii_digit())
            {
                raw_tag
            } else {
                "h2"
            };
            // Ultra-fast single-child unformatted text heading path (95% of Ghost headings!):
            if let Some(kids) = children_opt {
                if kids.len() == 1 {
                    if let Some(first) = kids.first().and_then(|c| c.as_object()) {
                        let mut ctype = "";
                        let mut ctext: Option<&str> = None;
                        let mut cfmt = 0u32;
                        for (k, v) in first.iter() {
                            match k {
                                "type" => ctype = v.as_str().unwrap_or(""),
                                "text" => ctext = v.as_str(),
                                "format" => cfmt = (v.as_u64().unwrap_or(0) as u32) & 0xff,
                                _ => {}
                            }
                        }
                        if matches!(ctype, "extended-text" | "text" | "tk" | "tab") && cfmt == 0 {
                            let text = ctext.unwrap_or(if ctype == "tab" { "\t" } else { "" });
                            ctx.plain_buf.clear();
                            ctx.plain_buf.push_str(text);
                            out.push('<');
                            out.push_str(tag);
                            out.push_str(" id=\"");
                            ctx.write_heading_id(out);
                            out.push_str("\">");
                            escape_html_text(text, out);
                            out.push_str("</");
                            out.push_str(tag);
                            out.push('>');
                            return Some(());
                        }
                    }
                }
            }
            let mut plain_buf = core::mem::take(&mut ctx.plain_buf);
            plain_buf.clear();
            let res = collect_text_content(node, &mut plain_buf, &mut ctx.last_error);
            ctx.plain_buf = plain_buf;
            res?;
            out.push('<');
            out.push_str(tag);
            out.push_str(" id=\"");
            ctx.write_heading_id(out);
            out.push_str("\">");
            if let Some(kids) = children_opt {
                render_children_arr(kids, ctx, out)?;
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
            Some(())
        }
        "list" => render_list(node, ctx, out),
        "extended-quote" | "quote" => {
            out.push_str("<blockquote>");
            if let Some(kids) = children_opt {
                render_children_arr(kids, ctx, out)?;
            }
            out.push_str("</blockquote>");
            Some(())
        }
        "aside" => {
            out.push_str("<blockquote class=\"kg-blockquote-alt\">");
            if let Some(kids) = children_opt {
                render_children_arr(kids, ctx, out)?;
            }
            out.push_str("</blockquote>");
            Some(())
        }
        "codeblock" => {
            let code = node.get("code").and_then(|v| v.as_str()).unwrap_or("");
            if code.trim().is_empty() {
                return Some(());
            }
            let lang = node.get("language").and_then(|v| v.as_str()).unwrap_or("");
            let caption = node.get("caption").and_then(|v| v.as_str()).unwrap_or("");
            if !caption.is_empty() {
                out.push_str("<figure class=\"kg-card kg-code-card\">");
            }
            out.push_str("<pre><code");
            if !lang.is_empty() {
                out.push_str(" class=\"language-");
                escape_html_attr(lang, out);
                out.push('"');
            }
            out.push('>');
            escape_html_text(code, out);
            out.push_str("</code></pre>");
            if !caption.is_empty() {
                out.push_str("<figcaption>");
                normalize_linkedom_html(caption, out);
                out.push_str("</figcaption></figure>");
            }
            Some(())
        }
        "horizontalrule" => {
            out.push_str("<hr>");
            Some(())
        }
        "paywall" => {
            out.push_str("<!--members-only-->");
            Some(())
        }
        "html" => {
            cards::render_html_card(node, out);
            Some(())
        }
        "image" => {
            cards::render_image_card(node, ctx.site_url, out);
            Some(())
        }
        "gallery" => {
            cards::render_gallery_card(node, ctx.site_url, out);
            Some(())
        }
        "audio" => {
            cards::render_audio_card(node, out);
            Some(())
        }
        "bookmark" => {
            cards::render_bookmark_card(node, out);
            Some(())
        }
        "button" => {
            cards::render_button_card(node, out);
            Some(())
        }
        "callout" => {
            cards::render_callout_card(node, out);
            Some(())
        }
        "call-to-action" => {
            cards::render_cta_card(node, out);
            Some(())
        }
        "embed" => {
            cards::render_embed_card(node, out);
            Some(())
        }
        "file" => {
            cards::render_file_card(node, out);
            Some(())
        }
        "header" => {
            cards::render_header_card(node, ctx.site_url, out);
            Some(())
        }
        "markdown" => {
            let md = node.get("markdown").and_then(|v| v.as_str()).unwrap_or("");
            if !md.is_empty() {
                render_markdown_into(md, out);
            }
            Some(())
        }
        "product" => {
            cards::render_product_card(node, out);
            Some(())
        }
        "signup" => {
            cards::render_signup_card(node, out);
            Some(())
        }
        "toggle" => {
            cards::render_toggle_card(node, out);
            Some(())
        }
        "transistor" => {
            cards::render_transistor_card(node, out);
            Some(())
        }
        "video" => {
            cards::render_video_card(node, out);
            Some(())
        }
        "email" | "email-cta" => {
            // Email-only cards render empty when target === "html"
            Some(())
        }
        _ => ctx.fail(format!("unknown node type: {ntype}")),
    }
}

/// Arena-reusing Ghost 6.80 Lexical renderer operating directly on an already-parsed `root` JSON object
/// (the object stored under `"root": { "type": "root", "children": [...] }`).
///
/// Appends rendered HTML directly to `html_out` and per-block errors to `errors_out`.
pub fn render_lexical_doc(
    root_obj: JsonRef<'_, '_>,
    site_url: &str,
    html_out: &mut String,
    errors_out: &mut Vec<String>,
) -> Result<(), &'static str> {
    if !root_obj.is_object() || root_obj.get("type").and_then(|v| v.as_str()) != Some("root") {
        return Err("not a Lexical document (root.children missing)");
    }
    let Some(children) = root_obj.get("children").and_then(|v| v.as_array()) else {
        return Err("not a Lexical document (root.children missing)");
    };

    // Trailing blank paragraph is dropped by Koenig renderer
    let render_len = if let Some(last) = children.last() {
        if matches!(is_paragraph_empty(last), Some(true)) {
            children.len() - 1
        } else {
            children.len()
        }
    } else {
        0
    };

    let mut ctx = LexicalCtx::new(site_url);
    for (idx, child) in children.into_iter().enumerate() {
        if idx >= render_len {
            break;
        }
        let saved_len = html_out.len();
        ctx.last_error = None;
        if render_top_level(child, &mut ctx, html_out).is_none() {
            html_out.truncate(saved_len);
            let ntype = child.get("type").and_then(|v| v.as_str()).unwrap_or("unknown");
            let detail = ctx
                .last_error
                .take()
                .unwrap_or_else(|| String::from("render failed"));
            errors_out.push(format!("block {idx} ({ntype}): {detail}"));
        }
    }
    Ok(())
}

/// Stateless Lexical JSON → HTML renderer achieving full Ghost 6.79.0 parity.
/// Returns a packed string `<JSON errors array>\n<rendered HTML>` so valid documents
/// start with `"[]\n"` with zero HTML re-serialization overhead.
pub fn render_lexical_full(lexical_json: &str, site_url: &str) -> String {
    let Some(doc) = parse_json(lexical_json) else {
        return String::from("[\"invalid JSON\"]\n");
    };
    let root = match doc.root().get("root") {
        Some(r) if r.is_object() => r,
        _ => return String::from("[\"not a Lexical document (root.children missing)\"]\n"),
    };
    let mut out = String::with_capacity(3 + lexical_json.len() / 2);
    out.push_str("[]\n");
    let mut errors: Vec<String> = Vec::new();
    if let Err(msg) = render_lexical_doc(root, site_url, &mut out, &mut errors) {
        let mut err_out = String::with_capacity(msg.len() + 6);
        err_out.push('[');
        push_json_str(&mut err_out, msg);
        err_out.push_str("]\n");
        return err_out;
    }

    if errors.is_empty() {
        out
    } else {
        let mut packed = String::with_capacity(out.len() + 64);
        packed.push('[');
        for (i, err) in errors.iter().enumerate() {
            if i > 0 {
                packed.push(',');
            }
            push_json_str(&mut packed, err);
        }
        packed.push_str("]\n");
        packed.push_str(&out[3..]);
        packed
    }
}

/// Fast-path stateless Lexical JSON → HTML renderer.
/// Returns `Some(html)` when the document is valid and all blocks render without error;
/// returns `None` on invalid JSON, invalid document structure, or any block error.
pub fn render_lexical_fast(lexical_json: &str, site_url: &str) -> Option<String> {
    let doc = parse_json(lexical_json)?;
    let root = doc.root().get("root")?;
    if !root.is_object() || root.get("type")?.as_str()? != "root" {
        return None;
    }
    let children = root.get("children")?.as_array()?;

    // Trailing blank paragraph is dropped by Koenig renderer
    let render_len = if let Some(last) = children.last() {
        if is_paragraph_empty(last)? {
            children.len() - 1
        } else {
            children.len()
        }
    } else {
        0
    };

    let mut ctx = LexicalCtx::new(site_url);
    let mut out = String::with_capacity(lexical_json.len() / 2);
    for (idx, child) in children.into_iter().enumerate() {
        if idx >= render_len {
            break;
        }
        render_top_level(child, &mut ctx, &mut out)?;
    }
    Some(out)
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn bench_lexical_render_and_from_html() {
        let mut children = String::new();
        for i in 0..60 {
            if i > 0 {
                children.push(',');
            }
            children.push_str(&format!(
                r#"{{"type":"extended-heading","version":1,"tag":"h2","direction":"ltr","format":"","indent":0,"children":[{{"type":"extended-text","version":1,"text":"Section {i} Heading","format":0,"style":"","mode":"normal","detail":0}}]}},{{"type":"paragraph","version":1,"direction":"ltr","format":"","indent":0,"children":[{{"type":"extended-text","version":1,"text":"Paragraph {i} with ","format":0,"style":"","mode":"normal","detail":0}},{{"type":"extended-text","version":1,"text":"bold","format":1,"style":"","mode":"normal","detail":0}},{{"type":"extended-text","version":1,"text":" and ","format":0,"style":"","mode":"normal","detail":0}},{{"type":"link","version":1,"url":"https://blog.spooky.sh/p/{i}","rel":"noopener","target":"_blank","title":null,"direction":"ltr","format":"","indent":0,"children":[{{"type":"extended-text","version":1,"text":"link {i}","format":2,"style":"","mode":"normal","detail":0}}]}}]}}"#
            ));
        }
        let lexical = format!(
            r#"{{"root":{{"children":[{children}],"direction":"ltr","format":"","indent":0,"type":"root","version":1}}}}"#
        );
        let html = render_lexical_fast(&lexical, "https://blog.spooky.sh").unwrap();

        fn run(name: &str, bytes_per_iter: usize, iters: u32, mut f: impl FnMut() -> usize) {
            for _ in 0..10 {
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
            eprintln!("[bench:spooky-lexical] {name:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)");
        }

        run("render_lexical_full (120n)", lexical.len(), 2_000, || {
            render_lexical_full(black_box(&lexical), "https://blog.spooky.sh").len()
        });
        run("lexical_from_html (120n)", html.len(), 2_000, || {
            lexical_from_html(black_box(&html)).len()
        });
    }
}
