//! Pure-Rust, zero-dependency Markdown renderer matching `@tryghost/kg-markdown-html-renderer`
//! (`markdown-it` with `{ html: true, breaks: true, linkify: true }` + `fuzzyLink: false` +
//! `markdown-it-footnote`, `markdown-it-lazy-headers`, `markdown-it-mark`,
//! `markdown-it-image-lazy-loading`, `namedHeaders`, `markdown-it-sub`, `markdown-it-sup`).

use std::borrow::Cow;
use std::collections::HashMap;

use spooky_html::{
    decode_html_strict, escape_html_attr, escape_html_text, kg_slugify, normalize_linkedom_html,
};
use spooky_json::{push_u64, push_usize};
use spooky_simd as simd;

#[inline]
fn escape_step(bytes: &[u8], i: usize) -> usize {
    let nb = bytes[i + 1];
    if nb < 0x80 {
        2
    } else if (nb & 0xE0) == 0xC0 {
        3.min(bytes.len() - i)
    } else if (nb & 0xF0) == 0xE0 {
        4.min(bytes.len() - i)
    } else {
        5.min(bytes.len() - i)
    }
}

const MAX_MD_DEPTH: usize = 32;

#[derive(Clone, Debug)]
struct LinkDef {
    url: String,
    title: Option<String>,
}

#[derive(Clone, Debug)]
enum Block {
    Heading { level: u8, text: String },
    Paragraph(String),
    CodeBlock { info: Option<String>, code: String },
    HtmlBlock { html: String, #[allow(dead_code)] has_trailing_nl: bool },
    Hr,
    Blockquote(Vec<Block>),
    List {
        ordered: bool,
        start: u64,
        tight: bool,
        items: Vec<Vec<Block>>,
    },
    Table {
        headers: Vec<String>,
        aligns: Vec<TableAlign>,
        rows: Vec<Vec<String>>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TableAlign {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug)]
struct FootnoteDef {
    blocks: Vec<Block>,
}

#[derive(Clone, Debug)]
enum FootnoteEntry {
    Ref { label: String, count: usize },
    Inline { text: String },
}

struct MdEnv {
    link_defs: HashMap<String, LinkDef>,
    footnote_defs: HashMap<String, FootnoteDef>,
    used_footnotes: Vec<FootnoteEntry>,
    used_footnote_map: HashMap<String, usize>,
    has_raw_html: bool,
}

impl MdEnv {
    fn new() -> Self {
        Self {
            link_defs: HashMap::new(),
            footnote_defs: HashMap::new(),
            used_footnotes: Vec::new(),
            used_footnote_map: HashMap::new(),
            has_raw_html: false,
        }
    }

    fn record_footnote_ref(&mut self, label: &str) -> Option<(usize, usize)> {
        if !self.footnote_defs.contains_key(label) {
            return None;
        }
        if let Some(&id) = self.used_footnote_map.get(label) {
            if let FootnoteEntry::Ref { count, .. } = &mut self.used_footnotes[id] {
                let sub = *count;
                *count += 1;
                return Some((id, sub));
            }
        }
        let id = self.used_footnotes.len();
        self.used_footnote_map.insert(label.to_string(), id);
        self.used_footnotes.push(FootnoteEntry::Ref {
            label: label.to_string(),
            count: 1,
        });
        Some((id, 0))
    }

    fn record_inline_footnote(&mut self, text: String) -> usize {
        let id = self.used_footnotes.len();
        self.used_footnotes.push(FootnoteEntry::Inline { text });
        id
    }
}

pub fn render_markdown(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let mut out = String::with_capacity(raw.len() + raw.len() / 2);
    render_markdown_into(raw, &mut out);
    out
}

pub fn render_markdown_into(raw: &str, out: &mut String) {
    if raw.is_empty() {
        return;
    }
    let normalized = normalize_input(raw);
    let lines: Vec<Line<'_>> = split_lines_with_nl(normalized.as_ref());
    let mut env = MdEnv::new();
    let blocks = parse_blocks(&lines, 0, &mut env);

    let start_len = out.len();
    render_blocks(&blocks, false, &mut env, out);

    if !env.used_footnotes.is_empty() {
        out.push_str("<hr class=\"footnotes-sep\">\n<section class=\"footnotes\">\n<ol class=\"footnotes-list\">\n");
        let entries = core::mem::take(&mut env.used_footnotes);
        for (id, entry) in entries.into_iter().enumerate() {
            out.push_str("<li id=\"fn");
            push_usize(out, id + 1);
            out.push_str("\" class=\"footnote-item\">");
            match entry {
                FootnoteEntry::Ref { label, count } => {
                    if let Some(def) = env.footnote_defs.get(&label).cloned() {
                        let mut body = String::new();
                        render_blocks(&def.blocks, false, &mut env, &mut body);
                        append_footnote_backrefs(&mut body, id + 1, count);
                        out.push_str(&body);
                    }
                }
                FootnoteEntry::Inline { text } => {
                    let mut p = String::from("<p>");
                    render_inline(&text, &mut env, &mut p, None);
                    p.push_str("</p>\n");
                    append_footnote_backrefs(&mut p, id + 1, 1);
                    out.push_str(&p);
                }
            }
            out.push_str("</li>\n");
        }
        out.push_str("</ol>\n</section>\n");
    }

    // Only run the full-doc `normalize_linkedom_html` pass when raw HTML blocks/inlines were present;
    // our own generated tags and text/attr escapers already match linkedom's exact output!
    if env.has_raw_html {
        let rendered = out.split_off(start_len);
        out.reserve(rendered.len());
        normalize_linkedom_html(&rendered, out);
    }
}

fn append_footnote_backrefs(body: &mut String, fn_num: usize, count: usize) {
    let mut backrefs = String::new();
    for sub in 0..count.max(1) {
        backrefs.push_str(" <a href=\"#fnref");
        push_usize(&mut backrefs, fn_num);
        if sub > 0 {
            backrefs.push(':');
            push_usize(&mut backrefs, sub);
        }
        backrefs.push_str("\" class=\"footnote-backref\">\u{21A9}\u{FE0E}</a>");
    }
    if let Some(pos) = body.rfind("</p>\n") {
        if pos + 5 == body.len() {
            body.insert_str(pos, &backrefs);
            return;
        }
    }
    body.push_str("<p>");
    body.push_str(backrefs.trim_start());
    body.push_str("</p>\n");
}

#[derive(Clone, Copy)]
struct Line<'a> {
    raw: &'a str,
    has_nl: bool,
}

fn normalize_input(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first) = simd::find_byte2(bytes, b'\r', 0) else {
        return Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..first]);
    let mut i = first;
    let n = bytes.len();
    while i < n {
        match bytes[i] {
            b'\r' => {
                if i + 1 < n && bytes[i + 1] == b'\n' {
                    i += 2;
                } else {
                    i += 1;
                }
                out.push('\n');
            }
            0 => {
                out.push('\u{FFFD}');
                i += 1;
            }
            _ => {
                let start = i;
                if let Some(rel) = simd::find_byte2(&bytes[i..], b'\r', 0) {
                    i += rel;
                    out.push_str(&s[start..i]);
                } else {
                    out.push_str(&s[start..]);
                    break;
                }
            }
        }
    }
    Cow::Owned(out)
}

fn split_lines_with_nl(s: &str) -> Vec<Line<'_>> {
    if s.is_empty() {
        return Vec::new();
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity((bytes.len() / 48).max(8));
    let mut start = 0usize;
    while let Some(rel) = simd::find_byte(&bytes[start..], b'\n') {
        let idx = start + rel;
        out.push(Line {
            raw: &s[start..idx],
            has_nl: true,
        });
        start = idx + 1;
    }
    if start < s.len() {
        out.push(Line {
            raw: &s[start..],
            has_nl: false,
        });
    }
    out
}

/// Counts indentation columns (expanding `\t` to 4-space tab stops) and returns `(cols, byte_idx)`.
#[inline]
fn line_indent(s: &str) -> (usize, usize) {
    let mut col = 0usize;
    let mut idx = 0usize;
    for b in s.bytes() {
        match b {
            b' ' => {
                col += 1;
                idx += 1;
            }
            b'\t' => {
                col += 4 - (col % 4);
                idx += 1;
            }
            _ => break,
        }
    }
    (col, idx)
}

/// Strips up to `n` columns of leading spaces/tabs from `s`, expanding partial tab into spaces if needed.
#[inline]
fn strip_indent(s: &str, n: usize) -> Cow<'_, str> {
    let mut col = 0usize;
    let mut idx = 0usize;
    let bytes = s.as_bytes();
    while idx < bytes.len() && col < n {
        match bytes[idx] {
            b' ' => {
                col += 1;
                idx += 1;
            }
            b'\t' => {
                let step = 4 - (col % 4);
                if col + step > n {
                    let rem = (col + step) - n;
                    let mut res = String::with_capacity(rem + s.len() - (idx + 1));
                    for _ in 0..rem {
                        res.push(' ');
                    }
                    res.push_str(&s[idx + 1..]);
                    return Cow::Owned(res);
                }
                col += step;
                idx += 1;
            }
            _ => break,
        }
    }
    Cow::Borrowed(&s[idx..])
}

fn is_blank(s: &str) -> bool {
    s.bytes().all(|b| b == b' ' || b == b'\t')
}

fn parse_atx_heading(s: &str) -> Option<(u8, String)> {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return None;
    }
    let rest = &s[idx..];
    let bytes = rest.as_bytes();
    if !bytes.starts_with(b"#") {
        return None;
    }
    let mut level = 0usize;
    while level < bytes.len() && bytes[level] == b'#' {
        level += 1;
        if level > 6 {
            return None;
        }
    }
    // markdown-it-lazy-headers allows `#title` without space!
    let mut content = rest[level..].trim_end_matches([' ', '\t']);
    // Strip optional closing ` ###` preceded by space
    let trimmed_hashes = content.trim_end_matches('#');
    if trimmed_hashes.len() < content.len() && trimmed_hashes.ends_with([' ', '\t']) {
        content = trimmed_hashes.trim_end_matches([' ', '\t']);
    }
    Some((level as u8, content.trim().to_string()))
}

fn parse_thematic_break(s: &str) -> bool {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return false;
    }
    let rest = s[idx..].trim_matches([' ', '\t']);
    if rest.is_empty() {
        return false;
    }
    let marker = rest.as_bytes()[0];
    if !matches!(marker, b'*' | b'-' | b'_') {
        return false;
    }
    let mut count = 0usize;
    for b in rest.bytes() {
        if b == marker {
            count += 1;
        } else if b != b' ' && b != b'\t' {
            return false;
        }
    }
    count >= 3
}

fn parse_setext_underline(s: &str) -> Option<u8> {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return None;
    }
    let rest = s[idx..].trim_matches([' ', '\t']);
    if rest.is_empty() {
        return None;
    }
    let marker = rest.as_bytes()[0];
    if marker != b'=' && marker != b'-' {
        return None;
    }
    if rest.bytes().all(|b| b == marker) {
        Some(if marker == b'=' { 1 } else { 2 })
    } else {
        None
    }
}

fn parse_fence_open(s: &str) -> Option<(u8, usize, usize, Option<String>)> {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return None;
    }
    let rest = &s[idx..];
    let bytes = rest.as_bytes();
    let ch = *bytes.first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let mut len = 0usize;
    while len < bytes.len() && bytes[len] == ch {
        len += 1;
    }
    if len < 3 {
        return None;
    }
    let info_raw = rest[len..].trim();
    if ch == b'`' && info_raw.contains('`') {
        return None;
    }
    let info = if info_raw.is_empty() {
        None
    } else {
        let first_word = info_raw.split_whitespace().next().unwrap_or("");
        if first_word.is_empty() {
            None
        } else {
            Some(unescape_md_string(first_word))
        }
    };
    Some((ch, len, col, info))
}

fn is_fence_close(s: &str, ch: u8, min_len: usize) -> bool {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return false;
    }
    let rest = s[idx..].trim_end_matches([' ', '\t']);
    rest.len() >= min_len && rest.bytes().all(|b| b == ch)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HtmlBlockKind {
    Type1ScriptPreStyle,
    Type2Comment,
    Type3Processing,
    Type4Decl,
    Type5Cdata,
    Type6BlockTag,
    Type7Standalone,
}

fn detect_html_block(s: &str, can_interrupt_p: bool) -> Option<(HtmlBlockKind, &'static str)> {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return None;
    }
    let rest = &s[idx..];
    let rb = rest.as_bytes();
    if rb.first() != Some(&b'<') {
        return None;
    }
    // Zero-alloc prefix lowercasing on stack (max block HTML tag prefix is 11 bytes `<figcaption`)
    let cap = rb.len().min(20);
    let mut lbuf = [0u8; 20];
    for k in 0..cap {
        lbuf[k] = rb[k].to_ascii_lowercase();
    }
    let lower = &lbuf[..cap];

    if lower.starts_with(b"<!--") {
        return Some((HtmlBlockKind::Type2Comment, "-->"));
    }
    if lower.starts_with(b"<?") {
        return Some((HtmlBlockKind::Type3Processing, "?>"));
    }
    if lower.starts_with(b"<![cdata[") {
        return Some((HtmlBlockKind::Type5Cdata, "]]>"));
    }
    if rb.len() >= 3 && rb[1] == b'!' && rb[2].is_ascii_alphabetic() {
        return Some((HtmlBlockKind::Type4Decl, ">"));
    }

    for &(prefix, end_tag) in &[
        (b"<pre" as &[u8], "</pre>"),
        (b"<script", "</script>"),
        (b"<style", "</style>"),
        (b"<textarea", "</textarea>"),
    ] {
        if let Some(after) = lower.strip_prefix(prefix) {
            if after.is_empty() || matches!(after[0], b' ' | b'\t' | b'>') {
                return Some((HtmlBlockKind::Type1ScriptPreStyle, end_tag));
            }
        }
    }

    let after_off = if rb.len() >= 2 && rb[1] == b'/' { 2 } else { 1 };
    let after_rb = &rb[after_off..];
    let tag_len = after_rb
        .iter()
        .take_while(|b| b.is_ascii_alphanumeric())
        .count();
    if tag_len > 0 && tag_len <= 16 {
        let mut tbuf = [0u8; 16];
        for k in 0..tag_len {
            tbuf[k] = after_rb[k].to_ascii_lowercase();
        }
        // SAFETY: `tbuf[..tag_len]` is ASCII alphanumeric.
        let tag = unsafe { core::str::from_utf8_unchecked(&tbuf[..tag_len]) };
        let tail = &after_rb[tag_len..];
        let boundary = tail.is_empty()
            || matches!(tail[0], b' ' | b'\t' | b'>')
            || tail.starts_with(b"/>");
        if boundary && is_block_html_tag(tag) {
            return Some((HtmlBlockKind::Type6BlockTag, ""));
        }
    }

    if !can_interrupt_p && is_standalone_html_tag_line(rest) {
        return Some((HtmlBlockKind::Type7Standalone, ""));
    }
    None
}

fn is_block_html_tag(tag: &str) -> bool {
    matches!(
        tag,
        "address"
            | "article"
            | "aside"
            | "base"
            | "basefont"
            | "blockquote"
            | "body"
            | "caption"
            | "center"
            | "col"
            | "colgroup"
            | "dd"
            | "details"
            | "dialog"
            | "dir"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "frame"
            | "frameset"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hr"
            | "html"
            | "iframe"
            | "legend"
            | "li"
            | "link"
            | "main"
            | "menu"
            | "menuitem"
            | "nav"
            | "noframes"
            | "ol"
            | "optgroup"
            | "option"
            | "p"
            | "param"
            | "search"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "title"
            | "tr"
            | "track"
            | "ul"
    )
}

fn is_standalone_html_tag_line(rest: &str) -> bool {
    let trimmed = rest.trim_end_matches([' ', '\t']);
    if !trimmed.starts_with('<') || !trimmed.ends_with('>') {
        return false;
    }
    let inner = &trimmed[1..trimmed.len() - 1];
    if inner.is_empty() {
        return false;
    }
    if let Some(close) = inner.strip_prefix('/') {
        let mut chars = close.chars();
        let Some(first) = chars.next() else {
            return false;
        };
        if !first.is_ascii_alphabetic() {
            return false;
        }
        return chars.all(|c| c.is_ascii_alphanumeric() || c == '-');
    }
    let mut p = 0;
    let b = inner.as_bytes();
    if !b[0].is_ascii_alphabetic() {
        return false;
    }
    while p < b.len() && (b[p].is_ascii_alphanumeric() || b[p] == b'-') {
        p += 1;
    }
    let name = &inner[..p];
    if name.eq_ignore_ascii_case("pre")
        || name.eq_ignore_ascii_case("script")
        || name.eq_ignore_ascii_case("style")
        || name.eq_ignore_ascii_case("textarea")
    {
        return false;
    }
    if p < b.len() && !matches!(b[p], b' ' | b'\t' | b'/') {
        return false;
    }
    // Single standalone open tag only: no `>` outside quotes anywhere inside `inner`
    let mut k = p;
    let mut quote = 0u8;
    while k < b.len() {
        let c = b[k];
        if quote != 0 {
            if c == quote {
                quote = 0;
            }
        } else if c == b'"' || c == b'\'' {
            quote = c;
        } else if c == b'>' {
            return false;
        }
        k += 1;
    }
    quote == 0
}

#[derive(Clone, Copy)]
struct ListMarker {
    ordered: bool,
    marker_char: u8,
    start: u64,
    content_col: usize,
    first_line_after_marker_col: usize,
    raw_offset: usize,
}

fn parse_list_marker(s: &str, in_paragraph: bool) -> Option<ListMarker> {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return None;
    }
    let rest = &s[idx..];
    let bytes = rest.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if matches!(bytes[0], b'-' | b'*' | b'+') {
        let marker_char = bytes[0];
        let after = &rest[1..];
        let (sp_cols, sp_bytes) = line_indent(after);
        let blank_after = sp_bytes == after.len();
        if sp_cols == 0 && !blank_after {
            return None;
        }
        let content_offset_cols = if blank_after || sp_cols >= 5 { 1 } else { sp_cols };
        let marker_end_col = col + 1;
        return Some(ListMarker {
            ordered: false,
            marker_char,
            start: 1,
            content_col: marker_end_col + content_offset_cols,
            first_line_after_marker_col: marker_end_col + sp_cols,
            raw_offset: idx + 1 + if blank_after { after.len() } else { sp_bytes },
        });
    }
    if bytes[0].is_ascii_digit() {
        let mut d = 0usize;
        while d < bytes.len() && bytes[d].is_ascii_digit() {
            d += 1;
            if d > 9 {
                return None;
            }
        }
        let delim = *bytes.get(d)?;
        if delim != b'.' && delim != b')' {
            return None;
        }
        let start = rest[..d].parse::<u64>().ok()?;
        let after = &rest[d + 1..];
        let (sp_cols, sp_bytes) = line_indent(after);
        let blank_after = sp_bytes == after.len();
        if sp_cols == 0 && !blank_after {
            return None;
        }
        if in_paragraph && (start != 1 || blank_after) {
            return None;
        }
        let content_offset_cols = if blank_after || sp_cols >= 5 { 1 } else { sp_cols };
        let marker_end_col = col + d + 1;
        return Some(ListMarker {
            ordered: true,
            marker_char: delim,
            start,
            content_col: marker_end_col + content_offset_cols,
            first_line_after_marker_col: marker_end_col + sp_cols,
            raw_offset: idx + d + 1 + if blank_after { after.len() } else { sp_bytes },
        });
    }
    None
}

#[inline]
fn parse_blockquote_line(s: &str) -> Option<Cow<'_, str>> {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return None;
    }
    let rest = &s[idx..];
    if !rest.starts_with('>') {
        return None;
    }
    let after = &rest[1..];
    if let Some(rem) = after.strip_prefix(' ') {
        Some(Cow::Borrowed(rem))
    } else if let Some(rem) = after.strip_prefix('\t') {
        let mut out = String::with_capacity(2 + rem.len());
        out.push_str("  ");
        out.push_str(rem);
        Some(Cow::Owned(out))
    } else {
        Some(Cow::Borrowed(after))
    }
}

fn parse_footnote_def_start(s: &str) -> Option<(&str, &str)> {
    let (col, idx) = line_indent(s);
    if col > 3 {
        return None;
    }
    let rest = &s[idx..];
    if !rest.starts_with("[^") {
        return None;
    }
    let bytes = rest.as_bytes();
    let mut pos = 2usize;
    while pos < bytes.len() {
        if bytes[pos] == b' ' || bytes[pos] == b'\t' {
            return None;
        }
        if bytes[pos] == b']' {
            break;
        }
        pos += 1;
    }
    if pos == 2 || pos + 1 >= bytes.len() || bytes[pos + 1] != b':' {
        return None;
    }
    let label = &rest[2..pos];
    let after = rest[pos + 2..].trim_start_matches([' ', '\t']);
    Some((label, after))
}

fn split_table_row(s: &str) -> Vec<String> {
    let trimmed = s.trim();
    let inner = trimmed
        .strip_prefix('|')
        .unwrap_or(trimmed);
    let inner = if inner.ends_with('|') && !inner.ends_with("\\|") {
        &inner[..inner.len() - 1]
    } else {
        inner
    };
    let mut cells = Vec::new();
    let mut cur = String::new();
    let bytes = inner.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'|' {
            cur.push('|');
            i += 2;
        } else if bytes[i] == b'|' {
            cells.push(cur.trim().to_string());
            cur.clear();
            i += 1;
        } else {
            let ch = inner[i..].chars().next().unwrap();
            cur.push(ch);
            i += ch.len_utf8();
        }
    }
    cells.push(cur.trim().to_string());
    cells
}

fn parse_table_delim_row(s: &str) -> Option<Vec<TableAlign>> {
    if !s.contains('|') {
        return None;
    }
    let cells = split_table_row(s);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for c in cells {
        let t = c.trim();
        if t.is_empty() {
            return None;
        }
        let left = t.starts_with(':');
        let right = t.ends_with(':');
        let core = t
            .strip_prefix(':')
            .unwrap_or(t)
            .strip_suffix(':')
            .unwrap_or(t.strip_prefix(':').unwrap_or(t));
        if core.is_empty() || !core.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => TableAlign::Center,
            (true, false) => TableAlign::Left,
            (false, true) => TableAlign::Right,
            (false, false) => TableAlign::None,
        });
    }
    Some(aligns)
}

fn can_interrupt_paragraph(s: &str) -> bool {
    if is_blank(s) {
        return true;
    }
    if parse_atx_heading(s).is_some()
        || parse_fence_open(s).is_some()
        || parse_thematic_break(s)
        || parse_blockquote_line(s).is_some()
        || parse_footnote_def_start(s).is_some()
        || parse_list_marker(s, true).is_some()
    {
        return true;
    }
    if let Some((kind, _)) = detect_html_block(s, true) {
        return kind != HtmlBlockKind::Type7Standalone;
    }
    false
}

fn parse_blocks(lines: &[Line<'_>], depth: usize, env: &mut MdEnv) -> Vec<Block> {
    let mut blocks = Vec::new();
    let n = lines.len();
    let mut i = 0usize;

    while i < n {
        let s = lines[i].raw;
        if is_blank(s) {
            i += 1;
            continue;
        }

        // 1. Footnote definition (top-level or nested)
        if let Some((label, first_after)) = parse_footnote_def_start(s) {
            let mut fn_lines: Vec<Cow<'_, str>> = Vec::new();
            if !first_after.is_empty() {
                fn_lines.push(Cow::Borrowed(first_after));
            }
            i += 1;
            while i < n {
                let ls = lines[i].raw;
                if is_blank(ls) {
                    let mut j = i + 1;
                    while j < n && is_blank(lines[j].raw) {
                        j += 1;
                    }
                    if j < n && line_indent(lines[j].raw).0 >= 4 {
                        for _ in i..j {
                            fn_lines.push(Cow::Borrowed(""));
                        }
                        i = j;
                        continue;
                    }
                    break;
                }
                let (col, _) = line_indent(ls);
                if col >= 4 {
                    fn_lines.push(strip_indent(ls, 4));
                    i += 1;
                } else if parse_footnote_def_start(ls).is_some() || can_interrupt_paragraph(ls) {
                    break;
                } else if !fn_lines.is_empty() && !is_blank(fn_lines.last().unwrap().as_ref()) {
                    fn_lines.push(Cow::Borrowed(ls.trim_start()));
                    i += 1;
                } else {
                    break;
                }
            }
            let inner_owned: Vec<Line<'_>> = fn_lines
                .iter()
                .map(|l| Line { raw: l.as_ref(), has_nl: true })
                .collect();
            let fn_blocks = if depth < MAX_MD_DEPTH {
                parse_blocks(&inner_owned, depth + 1, env)
            } else {
                Vec::new()
            };
            env.footnote_defs
                .entry(label.to_string())
                .or_insert(FootnoteDef { blocks: fn_blocks });
            continue;
        }

        // 2. Indented code block (>= 4 cols)
        let (col, _) = line_indent(s);
        if col >= 4 {
            let mut code_lines: Vec<Cow<'_, str>> = Vec::new();
            while i < n {
                let ls = lines[i].raw;
                if is_blank(ls) {
                    code_lines.push(Cow::Borrowed(""));
                    i += 1;
                } else if line_indent(ls).0 >= 4 {
                    code_lines.push(strip_indent(ls, 4));
                    i += 1;
                } else {
                    break;
                }
            }
            while code_lines.last().is_some_and(|l| l.is_empty()) {
                code_lines.pop();
            }
            let mut code = String::new();
            for (idx, line) in code_lines.iter().enumerate() {
                if idx > 0 {
                    code.push('\n');
                }
                code.push_str(line.as_ref());
            }
            if !code.is_empty() {
                code.push('\n');
            }
            blocks.push(Block::CodeBlock { info: None, code });
            continue;
        }

        // 3. Fenced code block
        if let Some((fch, flen, fcol, info)) = parse_fence_open(s) {
            i += 1;
            let mut code = String::new();
            while i < n {
                let ls = lines[i].raw;
                if is_fence_close(ls, fch, flen) {
                    i += 1;
                    break;
                }
                let stripped = strip_indent(ls, fcol);
                code.push_str(&stripped);
                code.push('\n');
                i += 1;
            }
            blocks.push(Block::CodeBlock { info, code });
            continue;
        }

        // 4. HTML block
        if let Some((kind, end_marker)) = detect_html_block(s, false) {
            let mut html = String::new();
            let mut has_trailing_nl = lines[i].has_nl;
            html.push_str(lines[i].raw);
            if lines[i].has_nl {
                html.push('\n');
            }
            let mut closed = match kind {
                HtmlBlockKind::Type1ScriptPreStyle => {
                    s.to_ascii_lowercase().contains(end_marker)
                }
                HtmlBlockKind::Type2Comment
                | HtmlBlockKind::Type3Processing
                | HtmlBlockKind::Type4Decl
                | HtmlBlockKind::Type5Cdata => s.contains(end_marker),
                HtmlBlockKind::Type6BlockTag | HtmlBlockKind::Type7Standalone => false,
            };
            i += 1;
            while i < n && !closed {
                let ls = lines[i].raw;
                if matches!(kind, HtmlBlockKind::Type6BlockTag | HtmlBlockKind::Type7Standalone)
                    && is_blank(ls)
                {
                    break;
                }
                html.push_str(ls);
                has_trailing_nl = lines[i].has_nl;
                if lines[i].has_nl {
                    html.push('\n');
                }
                match kind {
                    HtmlBlockKind::Type1ScriptPreStyle => {
                        if ls.to_ascii_lowercase().contains(end_marker) {
                            closed = true;
                        }
                    }
                    HtmlBlockKind::Type2Comment
                    | HtmlBlockKind::Type3Processing
                    | HtmlBlockKind::Type4Decl
                    | HtmlBlockKind::Type5Cdata => {
                        if ls.contains(end_marker) {
                            closed = true;
                        }
                    }
                    _ => {}
                }
                i += 1;
            }
            blocks.push(Block::HtmlBlock {
                html,
                has_trailing_nl,
            });
            continue;
        }

        // 5. ATX heading (with lazy-headers)
        if let Some((level, text)) = parse_atx_heading(s) {
            blocks.push(Block::Heading { level, text });
            i += 1;
            continue;
        }

        // 6. Blockquote
        if let Some(first_line) = parse_blockquote_line(s) {
            let mut bq_lines: Vec<Cow<'_, str>> = vec![first_line];
            i += 1;
            while i < n {
                let ls = lines[i].raw;
                if let Some(inner) = parse_blockquote_line(ls) {
                    bq_lines.push(inner);
                    i += 1;
                } else if !is_blank(ls)
                    && !can_interrupt_paragraph(ls)
                    && bq_lines.last().is_some_and(|prev| !is_blank(prev.as_ref()))
                {
                    // Lazy continuation inside paragraph
                    bq_lines.push(Cow::Borrowed(ls));
                    i += 1;
                } else {
                    break;
                }
            }
            let inner_lines: Vec<Line<'_>> = bq_lines
                .iter()
                .map(|l| Line { raw: l.as_ref(), has_nl: true })
                .collect();
            let inner_blocks = if depth < MAX_MD_DEPTH {
                parse_blocks(&inner_lines, depth + 1, env)
            } else {
                Vec::new()
            };
            blocks.push(Block::Blockquote(inner_blocks));
            continue;
        }

        // 7. Thematic break (hr)
        if parse_thematic_break(s) {
            blocks.push(Block::Hr);
            i += 1;
            continue;
        }

        // 8. List (ul / ol)
        if let Some(first_marker) = parse_list_marker(s, false) {
            let mut items_blocks: Vec<Vec<Block>> = Vec::new();
            let mut tight = true;
            let mut saw_blank_between_items = false;

            while i < n {
                let ls = lines[i].raw;
                let Some(marker) = parse_list_marker(ls, false) else {
                    break;
                };
                if marker.ordered != first_marker.ordered
                    || marker.marker_char != first_marker.marker_char
                {
                    break;
                }
                if saw_blank_between_items {
                    tight = false;
                }
                let mut item_lines: Vec<Cow<'_, str>> = Vec::new();
                let after_marker = &ls[marker.raw_offset..];
                if !is_blank(after_marker) {
                    let extra_spaces = marker.first_line_after_marker_col.saturating_sub(marker.content_col);
                    if extra_spaces > 0 {
                        let mut line_s = " ".repeat(extra_spaces);
                        line_s.push_str(after_marker);
                        item_lines.push(Cow::Owned(line_s));
                    } else {
                        item_lines.push(Cow::Borrowed(after_marker));
                    }
                } else {
                    item_lines.push(Cow::Borrowed(""));
                }
                i += 1;

                let mut item_blank_run = false;
                let mut blank_between_item_blocks = false;
                while i < n {
                    let cls = lines[i].raw;
                    if is_blank(cls) {
                        item_blank_run = true;
                        item_lines.push(Cow::Borrowed(""));
                        i += 1;
                        continue;
                    }
                    let (ccol, _) = line_indent(cls);
                    if ccol >= marker.content_col {
                        if item_blank_run && !item_lines.iter().all(|l| is_blank(l.as_ref())) {
                            blank_between_item_blocks = true;
                        }
                        item_blank_run = false;
                        item_lines.push(strip_indent(cls, marker.content_col));
                        i += 1;
                    } else if !item_blank_run
                        && !can_interrupt_paragraph(cls)
                        && parse_list_marker(cls, false).is_none()
                        && item_lines.last().is_some_and(|prev| !is_blank(prev.as_ref()))
                    {
                        // Lazy continuation line
                        item_lines.push(Cow::Borrowed(cls));
                        i += 1;
                    } else {
                        break;
                    }
                }
                while item_lines.last().is_some_and(|l| is_blank(l.as_ref())) {
                    item_lines.pop();
                    if i <= n {
                        saw_blank_between_items = true;
                    }
                }
                if item_blank_run {
                    saw_blank_between_items = true;
                }
                if blank_between_item_blocks {
                    tight = false;
                }
                let inner_lines: Vec<Line<'_>> = item_lines
                    .iter()
                    .map(|l| Line { raw: l.as_ref(), has_nl: true })
                    .collect();
                let parsed_item = if depth < MAX_MD_DEPTH {
                    parse_blocks(&inner_lines, depth + 1, env)
                } else {
                    Vec::new()
                };
                items_blocks.push(parsed_item);

                while i < n && is_blank(lines[i].raw) {
                    saw_blank_between_items = true;
                    i += 1;
                }
            }

            blocks.push(Block::List {
                ordered: first_marker.ordered,
                start: first_marker.start,
                tight,
                items: items_blocks,
            });
            continue;
        }

        // 9. GFM Table
        if i + 1 < n && s.contains('|') {
            if let Some(aligns) = parse_table_delim_row(lines[i + 1].raw) {
                let headers = split_table_row(s);
                if headers.len() == aligns.len() {
                    i += 2;
                    let mut rows = Vec::new();
                    while i < n {
                        let rs = lines[i].raw;
                        if is_blank(rs) || can_interrupt_paragraph(rs) {
                            break;
                        }
                        if !rs.contains('|') {
                            break;
                        }
                        let mut cells = split_table_row(rs);
                        cells.resize(aligns.len(), String::new());
                        rows.push(cells);
                        i += 1;
                    }
                    blocks.push(Block::Table {
                        headers,
                        aligns,
                        rows,
                    });
                    continue;
                }
            }
        }

        // 10. Paragraph / Setext Heading / Link Reference Definitions
        let mut para_lines: Vec<&str> = Vec::new();
        let mut setext_level: Option<u8> = None;
        para_lines.push(s.trim_start_matches([' ', '\t']));
        i += 1;
        while i < n {
            let ls = lines[i].raw;
            if is_blank(ls) {
                break;
            }
            if let Some(lvl) = parse_setext_underline(ls) {
                // Only setext if para_lines has non-ref content
                setext_level = Some(lvl);
                i += 1;
                break;
            }
            // GFM table can interrupt paragraph
            if i + 1 < n && ls.contains('|') {
                if let Some(aligns) = parse_table_delim_row(lines[i + 1].raw) {
                    if split_table_row(ls).len() == aligns.len() {
                        break;
                    }
                }
            }
            if can_interrupt_paragraph(ls) {
                break;
            }
            para_lines.push(ls.trim_start_matches([' ', '\t']));
            i += 1;
        }

        // Consume leading link reference definitions `[label]: url "title"`
        let mut start_line = 0usize;
        while start_line < para_lines.len() {
            if let Some((consumed, label, def)) = parse_link_ref_def(&para_lines[start_line..]) {
                let norm = normalize_link_label(&label);
                env.link_defs.entry(norm).or_insert(def);
                start_line += consumed;
            } else {
                break;
            }
        }
        if start_line >= para_lines.len() {
            if let Some(lvl) = setext_level {
                // Underlined empty paragraph after link defs -> thematic break if `---`!
                if lvl == 2 {
                    blocks.push(Block::Hr);
                }
            }
            continue;
        }

        let joined = para_lines[start_line..].join("\n").trim().to_string();
        if !joined.is_empty() {
            if let Some(level) = setext_level {
                blocks.push(Block::Heading {
                    level,
                    text: joined,
                });
            } else {
                blocks.push(Block::Paragraph(joined));
            }
        }
    }

    blocks
}

fn normalize_link_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut prev_ws = false;
    for c in label.trim().chars() {
        if c.is_whitespace() {
            if !prev_ws {
                out.push(' ');
                prev_ws = true;
            }
        } else {
            for lc in c.to_lowercase() {
                out.push(lc);
            }
            prev_ws = false;
        }
    }
    out
}

fn parse_link_ref_def(lines: &[&str]) -> Option<(usize, String, LinkDef)> {
    let first = lines[0];
    if !first.starts_with('[') || first.starts_with("[^") {
        return None;
    }
    // Single-line or multi-line `[label]: url "title"`
    let mut combined = String::from(first);
    let close = find_unescaped_bracket_end(&combined, 1)?;
    if close <= 1 {
        return None;
    }
    let label = combined[1..close].to_string();
    if label.trim().is_empty() || close + 1 >= combined.len() || combined.as_bytes()[close + 1] != b':' {
        return None;
    }
    let mut consumed = 1usize;
    let mut rest_start = close + 2;
    let rest_on_line = combined[rest_start..].trim();
    if rest_on_line.is_empty() && lines.len() > 1 {
        combined.push('\n');
        combined.push_str(lines[1]);
        consumed = 2;
    }
    let after_colon = combined[rest_start..].trim_start();
    if after_colon.is_empty() {
        return None;
    }
    let (url, after_url) = parse_link_dest(after_colon)?;
    let mut title = None;
    let tail = after_url.trim_start_matches([' ', '\t']);
    if !tail.is_empty() {
        if let Some((t, rem)) = parse_link_title(tail) {
            if rem.trim().is_empty() {
                title = Some(t);
            } else {
                return None;
            }
        } else {
            return None;
        }
    } else if consumed == 1 && lines.len() > 1 {
        let next_trim = lines[1].trim();
        if let Some((t, rem)) = parse_link_title(next_trim) {
            if rem.trim().is_empty() {
                title = Some(t);
                consumed = 2;
            }
        }
    }
    rest_start = 0;
    let _ = rest_start;
    Some((
        consumed,
        label,
        LinkDef {
            url: unescape_md_string(&url),
            title: title.map(|t| unescape_md_string(&t)),
        },
    ))
}

fn find_unescaped_bracket_end(s: &str, from: usize) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = from;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() {
            i += escape_step(b, i);
            continue;
        }
        if b[i] == b'[' {
            return None;
        }
        if b[i] == b']' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn parse_link_dest(s: &str) -> Option<(String, &str)> {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return None;
    }
    if bytes[0] == b'<' {
        let mut i = 1usize;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                i += escape_step(bytes, i);
                continue;
            }
            if bytes[i] == b'\n' || bytes[i] == b'<' {
                return None;
            }
            if bytes[i] == b'>' {
                return Some((s[1..i].to_string(), &s[i + 1..]));
            }
            i += 1;
        }
        return None;
    }
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' && i + 1 < bytes.len() {
            i += escape_step(bytes, i);
            continue;
        }
        if b <= b' ' || b == 0x7f {
            break;
        }
        if b == b'(' {
            depth += 1;
        } else if b == b')' {
            if depth == 0 {
                break;
            }
            depth -= 1;
        }
        i += 1;
    }
    if i == 0 || depth != 0 {
        return None;
    }
    Some((s[..i].to_string(), &s[i..]))
}

fn parse_link_title(s: &str) -> Option<(String, &str)> {
    let bytes = s.as_bytes();
    let (open, close) = match *bytes.first()? {
        b'"' => (b'"', b'"'),
        b'\'' => (b'\'', b'\''),
        b'(' => (b'(', b')'),
        _ => return None,
    };
    let mut i = 1usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += escape_step(bytes, i);
            continue;
        }
        if bytes[i] == open && open != close {
            return None;
        }
        if bytes[i] == close {
            return Some((s[1..i].to_string(), &s[i + 1..]));
        }
        i += 1;
    }
    None
}

fn render_blocks(blocks: &[Block], tight: bool, env: &mut MdEnv, out: &mut String) {
    let mut tmp = String::new();
    let mut slug = String::new();
    let mut heading_text = String::new();
    let mut heading_inner = String::new();
    for block in blocks {
        match block {
            Block::Heading { level, text } => {
                heading_inner.clear();
                heading_text.clear();
                render_inline(text, env, &mut heading_inner, Some(&mut heading_text));
                kg_slugify(&heading_text, &mut tmp, &mut slug);
                out.push('<');
                out.push('h');
                out.push((b'0' + *level) as char);
                if !slug.is_empty() {
                    out.push_str(" id=\"");
                    escape_html_attr(&slug, out);
                    out.push('"');
                }
                out.push('>');
                out.push_str(&heading_inner);
                out.push_str("</h");
                out.push((b'0' + *level) as char);
                out.push_str(">\n");
            }
            Block::Paragraph(text) => {
                if tight {
                    render_inline(text, env, out, None);
                } else {
                    out.push_str("<p>");
                    render_inline(text, env, out, None);
                    out.push_str("</p>\n");
                }
            }
            Block::CodeBlock { info, code } => {
                out.push_str("<pre><code");
                if let Some(lang) = info {
                    out.push_str(" class=\"language-");
                    escape_html_attr(lang, out);
                    out.push('"');
                }
                out.push('>');
                escape_html_text(code, out);
                out.push_str("</code></pre>\n");
            }
            Block::HtmlBlock {
                html,
                has_trailing_nl: _,
            } => {
                env.has_raw_html = true;
                out.push_str(html);
            }
            Block::Hr => {
                out.push_str("<hr>\n");
            }
            Block::Blockquote(inner) => {
                out.push_str("<blockquote>\n");
                render_blocks(inner, false, env, out);
                out.push_str("</blockquote>\n");
            }
            Block::List {
                ordered,
                start,
                tight: list_tight,
                items,
            } => {
                let tag = if *ordered { "ol" } else { "ul" };
                out.push('<');
                out.push_str(tag);
                if *ordered && *start != 1 {
                    out.push_str(" start=\"");
                    push_u64(out, *start);
                    out.push('"');
                }
                out.push_str(">\n");
                for item in items {
                    out.push_str("<li>");
                    if *list_tight {
                        for (idx, b) in item.iter().enumerate() {
                            match b {
                                Block::Paragraph(t) => {
                                    render_inline(t, env, out, None);
                                    if idx + 1 < item.len() {
                                        out.push('\n');
                                    }
                                }
                                _ => {
                                    if idx == 0 {
                                        out.push('\n');
                                    }
                                    render_blocks(core::slice::from_ref(b), true, env, out);
                                }
                            }
                        }
                    } else {
                        if !item.is_empty() {
                            out.push('\n');
                            render_blocks(item, false, env, out);
                        }
                    }
                    out.push_str("</li>\n");
                }
                out.push_str("</");
                out.push_str(tag);
                out.push_str(">\n");
            }
            Block::Table {
                headers,
                aligns,
                rows,
            } => {
                out.push_str("<table>\n<thead>\n<tr>\n");
                for (ci, h) in headers.iter().enumerate() {
                    out.push_str("<th");
                    push_table_align(*aligns.get(ci).unwrap_or(&TableAlign::None), out);
                    out.push('>');
                    render_inline(h, env, out, None);
                    out.push_str("</th>\n");
                }
                out.push_str("</tr>\n</thead>\n");
                if !rows.is_empty() {
                    out.push_str("<tbody>\n");
                    for row in rows {
                        out.push_str("<tr>\n");
                        for (ci, cell) in row.iter().enumerate() {
                            out.push_str("<td");
                            push_table_align(*aligns.get(ci).unwrap_or(&TableAlign::None), out);
                            out.push('>');
                            render_inline(cell, env, out, None);
                            out.push_str("</td>\n");
                        }
                        out.push_str("</tr>\n");
                    }
                    out.push_str("</tbody>\n");
                }
                out.push_str("</table>\n");
            }
        }
    }
}

fn push_table_align(a: TableAlign, out: &mut String) {
    match a {
        TableAlign::None => {}
        TableAlign::Left => out.push_str(" style=\"text-align:left\""),
        TableAlign::Center => out.push_str(" style=\"text-align:center\""),
        TableAlign::Right => out.push_str(" style=\"text-align:right\""),
    }
}

// ===============================================================================================================
// Inline Tokenizer + CommonMark Delimiter Matching

#[derive(Clone, Debug)]
enum InlineTok<'a> {
    Text(Cow<'a, str>),
    SoftBreak,
    HardBreak,
    Code(Cow<'a, str>),
    Html(Cow<'a, str>),
    OpenTag(&'static str),
    CloseTag(&'static str),
    LinkOpen { href: String, title: Option<String> },
    LinkClose,
    Image { src: String, alt: String, title: Option<String> },
    FootnoteRef { id: usize, sub_id: usize },
}

#[derive(Clone, Debug)]
struct Delim {
    marker: u8,
    len: usize,
    can_open: bool,
    can_close: bool,
    tok_idx: usize,
    active: bool,
}

fn is_ascii_punct_md(b: u8) -> bool {
    b.is_ascii_punctuation()
}

fn is_unicode_punct(c: char) -> bool {
    c.is_ascii_punctuation()
        || matches!(
            c,
            '\u{00A0}'..='\u{00BF}'
                | '\u{2000}'..='\u{206F}'
                | '\u{2E00}'..='\u{2E7F}'
                | '\u{3000}'..='\u{303F}'
        )
}

fn unescape_md_string(s: &str) -> String {
    let decoded = decode_html_strict(s);
    let d = decoded.as_ref();
    if !d.contains('\\') {
        return d.to_string();
    }
    let mut out = String::with_capacity(d.len());
    let b = d.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\' && i + 1 < b.len() && is_ascii_punct_md(b[i + 1]) {
            out.push(b[i + 1] as char);
            i += 2;
        } else {
            let ch = d[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn unescape_sub_sup_string(s: &str) -> String {
    if !s.contains('\\') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 1 < b.len()
            && (is_ascii_punct_md(b[i + 1]) || b[i + 1] == b' ')
        {
            out.push(b[i + 1] as char);
            i += 2;
        } else {
            let ch = s[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn is_valid_md_url(url: &str) -> bool {
    let trimmed = url.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("javascript:")
        || lower.starts_with("vbscript:")
        || lower.starts_with("file:")
    {
        return false;
    }
    if let Some(after) = lower.strip_prefix("data:") {
        return after.starts_with("image/gif;")
            || after.starts_with("image/png;")
            || after.starts_with("image/jpeg;")
            || after.starts_with("image/webp;");
    }
    true
}

fn render_inline(src: &str, env: &mut MdEnv, out: &mut String, heading_acc: Option<&mut String>) {
    let toks = tokenize_inline(src, 0, env);
    let mut inside_link = 0usize;
    for tok in &toks {
        match tok {
            InlineTok::Text(t) => {
                if inside_link == 0 {
                    linkify_and_escape(t.as_ref(), out);
                } else {
                    escape_html_text(t.as_ref(), out);
                }
            }
            InlineTok::SoftBreak | InlineTok::HardBreak => {
                out.push_str("<br>\n");
            }
            InlineTok::Code(c) => {
                out.push_str("<code>");
                escape_html_text(c.as_ref(), out);
                out.push_str("</code>");
            }
            InlineTok::Html(h) => {
                env.has_raw_html = true;
                out.push_str(h.as_ref());
            }
            InlineTok::OpenTag(tag) => {
                out.push('<');
                out.push_str(tag);
                out.push('>');
            }
            InlineTok::CloseTag(tag) => {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            InlineTok::LinkOpen { href, title } => {
                inside_link += 1;
                out.push_str("<a href=\"");
                escape_url_attr(href, out);
                out.push('"');
                if let Some(t) = title {
                    out.push_str(" title=\"");
                    escape_html_attr(t, out);
                    out.push('"');
                }
                out.push('>');
            }
            InlineTok::LinkClose => {
                inside_link = inside_link.saturating_sub(1);
                out.push_str("</a>");
            }
            InlineTok::Image { src, alt, title } => {
                out.push_str("<img src=\"");
                escape_url_attr(src, out);
                out.push_str("\" alt=\"");
                escape_html_attr(alt, out);
                out.push('"');
                if let Some(t) = title {
                    out.push_str(" title=\"");
                    escape_html_attr(t, out);
                    out.push('"');
                }
                out.push_str(" loading=\"lazy\">");
            }
            InlineTok::FootnoteRef { id, sub_id } => {
                out.push_str("<sup class=\"footnote-ref\"><a href=\"#fn");
                push_usize(out, id + 1);
                out.push_str("\" id=\"fnref");
                push_usize(out, id + 1);
                if *sub_id > 0 {
                    out.push(':');
                    push_usize(out, *sub_id);
                }
                out.push_str("\">[");
                push_usize(out, id + 1);
                if *sub_id > 0 {
                    out.push(':');
                    push_usize(out, *sub_id);
                }
                out.push_str("]</a></sup>");
            }
        }
    }
    if let Some(acc) = heading_acc {
        collect_heading_content(&toks, acc);
    }
}

fn collect_heading_content(toks: &[InlineTok<'_>], out: &mut String) {
    for tok in toks {
        match tok {
            InlineTok::Text(t) | InlineTok::Code(t) | InlineTok::Html(t) => out.push_str(t.as_ref()),
            InlineTok::SoftBreak | InlineTok::HardBreak => out.push('\n'),
            InlineTok::Image { alt, .. } => out.push_str(alt),
            _ => {}
        }
    }
}

fn collect_alt_text(toks: &[InlineTok<'_>], out: &mut String) {
    for tok in toks {
        match tok {
            InlineTok::Text(t) => out.push_str(t.as_ref()),
            InlineTok::Image { alt, .. } => out.push_str(alt),
            _ => {}
        }
    }
}

fn escape_url_attr(url: &str, out: &mut String) {
    // Encode spaces, <, >, ", and non-ASCII like mdurl.encode + linkedom attribute serializer.
    let bytes = url.as_bytes();
    let n = bytes.len();
    let mut last = 0usize;
    while let Some(rel) = simd::find_url_attr_special(&bytes[last..]) {
        let i = last + rel;
        let b = bytes[i];
        if b == b'&' {
            // Keep `&` raw to match linkedom attribute serialization (bulk-copy through).
            if i + 1 > last {
                out.push_str(&url[last..i + 1]);
            }
            last = i + 1;
            continue;
        }
        if i > last {
            out.push_str(&url[last..i]);
        }
        match b {
            b'"' => out.push_str("&quot;"),
            b'<' => out.push_str("%3C"),
            b'>' => out.push_str("%3E"),
            b' ' => out.push_str("%20"),
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                let esc = [b'%', HEX[(b >> 4) as usize], HEX[(b & 0xF) as usize]];
                // SAFETY: `esc` is pure ASCII.
                out.push_str(unsafe { core::str::from_utf8_unchecked(&esc) });
            }
        }
        last = i + 1;
    }
    if last < n {
        out.push_str(&url[last..]);
    }
}

fn is_linkify_2ch_tld(a: u8, b: u8) -> bool {
    let a = a.to_ascii_lowercase();
    let b = b.to_ascii_lowercase();
    let allowed: &[u8] = match a {
        b'a' => b"cdefgilmnoqrstuwxz",
        b'b' => b"abdefghijmnorstvwyz",
        b'c' => b"acdfghiklmnoruvwxyz",
        b'd' => b"ejkmoz",
        b'e' => b"cegrstu",
        b'f' => b"ijkmor",
        b'g' => b"abdefghilmnpqrstuwy",
        b'h' => b"kmnrtu",
        b'i' => b"delmnoqrst",
        b'j' => b"emop",
        b'k' => b"eghimnprwyz",
        b'l' => b"abcikrstuvy",
        b'm' => b"acdeghklmnopqrstuvwxyz",
        b'n' => b"acefgilopruz",
        b'o' => b"m",
        b'p' => b"aefghklmnrstwy",
        b'q' => b"a",
        b'r' => b"eosuw",
        b's' => b"abcdeghijklmnortuvxyz",
        b't' => b"cdfghjklmnortvwz",
        b'u' => b"agksyz",
        b'v' => b"aceginu",
        b'w' => b"fs",
        b'y' => b"et",
        b'z' => b"amw",
        _ => return false,
    };
    allowed.contains(&b)
}

fn is_linkify_tld(tld: &str) -> bool {
    let b = tld.as_bytes();
    if b.len() == 2 && b[0].is_ascii_alphabetic() && b[1].is_ascii_alphabetic() {
        return is_linkify_2ch_tld(b[0], b[1]);
    }
    if tld == "рф" || tld == "РФ" || tld == "Рф" || tld == "рФ" {
        return true;
    }
    if b.len() >= 5 && b[..4].eq_ignore_ascii_case(b"xn--") {
        return b[4..].iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-');
    }
    if b.len() < 3 || b.len() > 6 {
        return false;
    }
    let mut lbuf = [0u8; 6];
    for (k, &ch) in b.iter().enumerate() {
        lbuf[k] = ch.to_ascii_lowercase();
    }
    match &lbuf[..b.len()] {
        b"biz" | b"com" | b"edu" | b"gov" | b"net" | b"org" | b"pro" | b"web" | b"xxx"
        | b"aero" | b"asia" | b"coop" | b"info" | b"museum" | b"name" | b"shop" => true,
        _ => false,
    }
}

#[inline]
fn is_email_name_char(b: u8, first: bool) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'-' | b';' | b':' | b'&' | b'=' | b'+' | b'$' | b',' | b'.' | b'_'
        )
        || (!first && b == b'"')
}

fn try_parse_fuzzy_email(text: &str, at_pos: usize, min_start: usize) -> Option<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut start = at_pos;
    let mut steps = 0usize;
    while start > min_start && steps < 64 {
        let prev = bytes[start - 1];
        if !is_email_name_char(prev, false) {
            break;
        }
        start -= 1;
        steps += 1;
    }
    while start < at_pos && !is_email_name_char(bytes[start], true) {
        start += 1;
    }
    if start >= at_pos || at_pos - start > 64 {
        return None;
    }
    if start > min_start && (bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'@') {
        return None;
    }
    // Parse domain after `@`: requires >= 2 labels and valid linkify TLD
    let mut i = at_pos + 1;
    let mut last_dot = None;
    while i < bytes.len() {
        let b = bytes[i];
        if b.is_ascii_alphanumeric() || b == b'-' {
            i += 1;
        } else if b == b'.' && i > at_pos + 1 && bytes.get(i - 1) != Some(&b'.') {
            if let Some(&nb) = bytes.get(i + 1) {
                if nb.is_ascii_alphanumeric() {
                    last_dot = Some(i);
                    i += 1;
                    continue;
                }
            }
            break;
        } else {
            break;
        }
    }
    let dot = last_dot?;
    if i <= dot + 1 {
        return None;
    }
    // Reject if domain ends right before another label/domain-like char or `/`
    if i < bytes.len() && (bytes[i] == b'@' || bytes[i] == b'_') {
        return None;
    }
    let tld = &text[dot + 1..i];
    if !is_linkify_tld(tld) {
        return None;
    }
    Some((start, i))
}

fn linkify_and_escape(text: &str, out: &mut String) {
    let bytes = text.as_bytes();
    let n = bytes.len();
    let Some(first_rel) = simd::find_linkify_trigger(bytes) else {
        escape_html_text(text, out);
        return;
    };

    let mut scan = first_rel;
    let mut last = 0usize;

    loop {
        let b = bytes[scan];
        if b == b':' {
            // Check `https://`, `http://`, `ftp://`, `mailto:` ending at `:`
            let cand: Option<(usize, usize)> = if scan + 2 < n
                && bytes[scan + 1] == b'/'
                && bytes[scan + 2] == b'/'
            {
                if scan >= last + 5 && &bytes[scan - 5..scan] == b"https" {
                    Some((scan - 5, 8))
                } else if scan >= last + 4 && &bytes[scan - 4..scan] == b"http" {
                    Some((scan - 4, 7))
                } else if scan >= last + 3 && &bytes[scan - 3..scan] == b"ftp" {
                    Some((scan - 3, 6))
                } else {
                    None
                }
            } else if scan >= last + 6 && &bytes[scan - 6..scan] == b"mailto" {
                Some((scan - 6, 7))
            } else {
                None
            };
            if let Some((i, scheme_len)) = cand {
                let valid_prev = i == 0
                    || bytes[i - 1].is_ascii_whitespace()
                    || matches!(bytes[i - 1], b'(' | b'[' | b'<' | b'"' | b'\'');
                if valid_prev {
                    let mut end = i + scheme_len;
                    while end < n {
                        let c = bytes[end];
                        if c.is_ascii_whitespace() || matches!(c, b'<' | b'>' | b'"') {
                            break;
                        }
                        end += 1;
                    }
                    while end > i + scheme_len {
                        let tail = bytes[end - 1];
                        if matches!(tail, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'') {
                            end -= 1;
                        } else if tail == b')' {
                            let opens = bytes[i..end].iter().filter(|&&c| c == b'(').count();
                            let closes = bytes[i..end].iter().filter(|&&c| c == b')').count();
                            if closes > opens {
                                end -= 1;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    if end > i + scheme_len {
                        if i > last {
                            escape_html_text(&text[last..i], out);
                        }
                        let url = &text[i..end];
                        out.push_str("<a href=\"");
                        escape_url_attr(url, out);
                        out.push_str("\">");
                        escape_html_text(url, out);
                        out.push_str("</a>");
                        last = end;
                        scan = end;
                        if let Some(rel) = simd::find_linkify_trigger(&bytes[scan..]) {
                            scan += rel;
                            continue;
                        }
                        break;
                    }
                }
            }
        } else if b == b'/' {
            let i = scan;
            if i + 1 < n
                && bytes[i + 1] == b'/'
                && (i == 0
                    || ((bytes[i - 1].is_ascii_whitespace()
                        || matches!(bytes[i - 1], b'(' | b'[' | b'<' | b'"' | b'\''))
                        && !(i >= 3 && matches!(bytes[i - 1], b':' | b'/'))))
            {
                let host = &text[i + 2..];
                let has_dot = host
                    .bytes()
                    .take_while(|c| {
                        !c.is_ascii_whitespace()
                            && !matches!(c, b'/' | b'?' | b'#' | b'"' | b'<' | b'>')
                    })
                    .any(|c| c == b'.');
                if has_dot {
                    let scheme_len = 2;
                    let mut end = i + scheme_len;
                    while end < n {
                        let c = bytes[end];
                        if c.is_ascii_whitespace() || matches!(c, b'<' | b'>' | b'"') {
                            break;
                        }
                        end += 1;
                    }
                    while end > i + scheme_len {
                        let tail = bytes[end - 1];
                        if matches!(tail, b'.' | b',' | b';' | b':' | b'!' | b'?' | b'\'') {
                            end -= 1;
                        } else if tail == b')' {
                            let opens = bytes[i..end].iter().filter(|&&c| c == b'(').count();
                            let closes = bytes[i..end].iter().filter(|&&c| c == b')').count();
                            if closes > opens {
                                end -= 1;
                            } else {
                                break;
                            }
                        } else {
                            break;
                        }
                    }
                    if end > i + scheme_len {
                        if i > last {
                            escape_html_text(&text[last..i], out);
                        }
                        let url = &text[i..end];
                        out.push_str("<a href=\"");
                        escape_url_attr(url, out);
                        out.push_str("\">");
                        escape_html_text(url, out);
                        out.push_str("</a>");
                        last = end;
                        scan = end;
                        if let Some(rel) = simd::find_linkify_trigger(&bytes[scan..]) {
                            scan += rel;
                            continue;
                        }
                        break;
                    }
                }
            }
        } else if b == b'@' {
            if let Some((estart, eend)) = try_parse_fuzzy_email(text, scan, last) {
                if estart > last {
                    escape_html_text(&text[last..estart], out);
                }
                let email = &text[estart..eend];
                out.push_str("<a href=\"mailto:");
                escape_url_attr(email, out);
                out.push_str("\">");
                escape_html_text(email, out);
                out.push_str("</a>");
                last = eend;
                scan = eend;
                if let Some(rel) = simd::find_linkify_trigger(&bytes[scan..]) {
                    scan += rel;
                    continue;
                }
                break;
            }
        }

        scan += 1;
        if let Some(rel) = simd::find_linkify_trigger(&bytes[scan..]) {
            scan += rel;
        } else {
            break;
        }
    }
    if last < n {
        escape_html_text(&text[last..], out);
    }
}

fn tokenize_inline<'a>(src: &'a str, depth: usize, env: &mut MdEnv) -> Vec<InlineTok<'a>> {
    if depth >= MAX_MD_DEPTH {
        return vec![InlineTok::Text(Cow::Borrowed(src))];
    }
    let bytes = src.as_bytes();
    let n = bytes.len();
    // Ultra-fast path: no markdown inline special bytes anywhere in `src`!
    let Some(first_special) = simd::find_md_inline_special(bytes) else {
        return if src.is_empty() {
            Vec::new()
        } else {
            vec![InlineTok::Text(Cow::Borrowed(src))]
        };
    };

    let mut toks: Vec<InlineTok<'a>> = Vec::with_capacity(8);
    let mut delims: Vec<Delim> = Vec::new();
    let mut i = first_special;
    let mut text_buf = String::new();
    let mut entity_buf = String::new();

    if first_special > 0 {
        // Defer allocation: if the first special byte is `\n` or `\`, it may trim trailing spaces;
        // otherwise push borrowed slice directly!
        if bytes[first_special] == b'\n' || bytes[first_special] == b'\\' {
            text_buf.push_str(&src[..first_special]);
        } else {
            toks.push(InlineTok::Text(Cow::Borrowed(&src[..first_special])));
        }
    }

    let flush_text = |buf: &mut String, out: &mut Vec<InlineTok<'a>>| {
        if !buf.is_empty() {
            out.push(InlineTok::Text(Cow::Owned(core::mem::take(buf))));
        }
    };

    while i < n {
        let b = bytes[i];
        match b {
            b'\n' => {
                // If text_buf is empty, check if last token is a borrowed text ending in spaces.
                if text_buf.is_empty() {
                    if let Some(InlineTok::Text(Cow::Borrowed(prev))) = toks.last_mut() {
                        let pb = prev.as_bytes();
                        let mut trimmed = pb.len();
                        let mut sp = 0usize;
                        while trimmed > 0 && pb[trimmed - 1] == b' ' {
                            trimmed -= 1;
                            sp += 1;
                        }
                        if sp > 0 {
                            *prev = &prev[..trimmed];
                            if prev.is_empty() {
                                toks.pop();
                            }
                            if sp >= 2 {
                                toks.push(InlineTok::HardBreak);
                            } else {
                                toks.push(InlineTok::SoftBreak);
                            }
                            i += 1;
                            while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                                i += 1;
                            }
                            continue;
                        }
                    }
                }
                let mut trimmed = text_buf.len();
                let tb = text_buf.as_bytes();
                let mut sp = 0usize;
                while trimmed > 0 && tb[trimmed - 1] == b' ' {
                    trimmed -= 1;
                    sp += 1;
                }
                text_buf.truncate(trimmed);
                flush_text(&mut text_buf, &mut toks);
                if sp >= 2 {
                    toks.push(InlineTok::HardBreak);
                } else {
                    toks.push(InlineTok::SoftBreak);
                }
                i += 1;
                while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
            }
            b'\\' => {
                if i + 1 < n {
                    let nb = bytes[i + 1];
                    if nb == b'\n' {
                        if text_buf.is_empty() {
                            if let Some(InlineTok::Text(Cow::Borrowed(prev))) = toks.last_mut() {
                                *prev = prev.trim_end_matches(' ');
                                if prev.is_empty() {
                                    toks.pop();
                                }
                            }
                        } else {
                            let trimmed = text_buf.trim_end_matches(' ').len();
                            text_buf.truncate(trimmed);
                            flush_text(&mut text_buf, &mut toks);
                        }
                        toks.push(InlineTok::HardBreak);
                        i += 2;
                        while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                            i += 1;
                        }
                        continue;
                    }
                    if is_ascii_punct_md(nb) {
                        text_buf.push(nb as char);
                        i += 2;
                        continue;
                    }
                }
                text_buf.push('\\');
                i += 1;
            }
            b'&' => {
                entity_buf.clear();
                if let Some(end) = spooky_html::try_decode_entity_strict(bytes, i, &mut entity_buf) {
                    text_buf.push_str(&entity_buf);
                    i = end;
                } else {
                    text_buf.push('&');
                    i += 1;
                }
            }
            b'`' => {
                let mut tick_len = 0usize;
                while i + tick_len < n && bytes[i + tick_len] == b'`' {
                    tick_len += 1;
                }
                let mut j = i + tick_len;
                let mut found = None;
                while let Some(rel) = simd::find_byte(&bytes[j..], b'`') {
                    j += rel;
                    let mut clen = 0usize;
                    while j + clen < n && bytes[j + clen] == b'`' {
                        clen += 1;
                    }
                    if clen == tick_len {
                        found = Some(j);
                        break;
                    }
                    j += clen;
                }
                if let Some(end_idx) = found {
                    flush_text(&mut text_buf, &mut toks);
                    let raw_code = &src[i + tick_len..end_idx];
                    let code: Cow<'a, str> = if simd::find_byte(raw_code.as_bytes(), b'\n').is_some()
                    {
                        let mut c = raw_code.replace('\n', " ");
                        if c.len() >= 2
                            && c.starts_with(' ')
                            && c.ends_with(' ')
                            && !c.bytes().all(|ch| ch == b' ')
                        {
                            c = c[1..c.len() - 1].to_string();
                        }
                        Cow::Owned(c)
                    } else if raw_code.len() >= 2
                        && raw_code.starts_with(' ')
                        && raw_code.ends_with(' ')
                        && !raw_code.bytes().all(|ch| ch == b' ')
                    {
                        Cow::Borrowed(&raw_code[1..raw_code.len() - 1])
                    } else {
                        Cow::Borrowed(raw_code)
                    };
                    toks.push(InlineTok::Code(code));
                    i = end_idx + tick_len;
                } else {
                    text_buf.push_str(&src[i..i + tick_len]);
                    i += tick_len;
                }
            }
            b'<' => {
                if let Some((html, end)) = parse_autolink_or_inline_html(src, i) {
                    flush_text(&mut text_buf, &mut toks);
                    match html {
                        AutoOrHtml::UrlLink(u) => {
                            toks.push(InlineTok::LinkOpen {
                                href: u.clone(),
                                title: None,
                            });
                            toks.push(InlineTok::Text(Cow::Owned(u)));
                            toks.push(InlineTok::LinkClose);
                        }
                        AutoOrHtml::EmailLink(e) => {
                            toks.push(InlineTok::LinkOpen {
                                href: format!("mailto:{e}"),
                                title: None,
                            });
                            toks.push(InlineTok::Text(Cow::Owned(e)));
                            toks.push(InlineTok::LinkClose);
                        }
                        AutoOrHtml::RawHtml(h) => {
                            toks.push(InlineTok::Html(Cow::Owned(h)));
                        }
                    }
                    i = end;
                } else {
                    text_buf.push('<');
                    i += 1;
                }
            }
            b'^' => {
                if i + 1 < n && bytes[i + 1] == b'[' {
                    if let Some(end_b) = find_link_label_end(src, i + 1) {
                        flush_text(&mut text_buf, &mut toks);
                        let inner = src[i + 2..end_b].to_string();
                        let id = env.record_inline_footnote(inner);
                        toks.push(InlineTok::FootnoteRef { id, sub_id: 0 });
                        i = end_b + 1;
                        continue;
                    }
                }
                if let Some((content, end)) = parse_sub_sup_span(src, i, b'^') {
                    flush_text(&mut text_buf, &mut toks);
                    toks.push(InlineTok::OpenTag("sup"));
                    toks.push(InlineTok::Text(Cow::Owned(content)));
                    toks.push(InlineTok::CloseTag("sup"));
                    i = end;
                } else {
                    text_buf.push('^');
                    i += 1;
                }
            }
            b'~' => {
                if i + 1 < n && bytes[i + 1] == b'~' {
                    let (len, can_open, can_close) = scan_delims(src, i, b'~');
                    flush_text(&mut text_buf, &mut toks);
                    let tok_idx = toks.len();
                    toks.push(InlineTok::Text(Cow::Borrowed(&src[i..i + len])));
                    delims.push(Delim {
                        marker: b'~',
                        len,
                        can_open,
                        can_close,
                        tok_idx,
                        active: true,
                    });
                    i += len;
                } else if let Some((content, end)) = parse_sub_sup_span(src, i, b'~') {
                    flush_text(&mut text_buf, &mut toks);
                    toks.push(InlineTok::OpenTag("sub"));
                    toks.push(InlineTok::Text(Cow::Owned(content)));
                    toks.push(InlineTok::CloseTag("sub"));
                    i = end;
                } else {
                    text_buf.push('~');
                    i += 1;
                }
            }
            b'=' if i + 1 < n && bytes[i + 1] == b'=' => {
                let (len, can_open, can_close) = scan_delims(src, i, b'=');
                flush_text(&mut text_buf, &mut toks);
                let tok_idx = toks.len();
                toks.push(InlineTok::Text(Cow::Borrowed(&src[i..i + len])));
                delims.push(Delim {
                    marker: b'=',
                    len,
                    can_open,
                    can_close,
                    tok_idx,
                    active: true,
                });
                i += len;
            }
            b'*' | b'_' => {
                let (len, can_open, can_close) = scan_delims(src, i, b);
                flush_text(&mut text_buf, &mut toks);
                let tok_idx = toks.len();
                toks.push(InlineTok::Text(Cow::Borrowed(&src[i..i + len])));
                delims.push(Delim {
                    marker: b,
                    len,
                    can_open,
                    can_close,
                    tok_idx,
                    active: true,
                });
                i += len;
            }
            b'!' if i + 1 < n && bytes[i + 1] == b'[' => {
                if let Some((alt_raw, url, title, end)) = parse_link_or_image(src, i + 1, env) {
                    flush_text(&mut text_buf, &mut toks);
                    let alt_toks = tokenize_inline(&alt_raw, depth + 1, env);
                    let mut alt = String::new();
                    collect_alt_text(&alt_toks, &mut alt);
                    toks.push(InlineTok::Image {
                        src: url,
                        alt,
                        title,
                    });
                    i = end;
                } else {
                    text_buf.push('!');
                    i += 1;
                }
            }
            b'[' => {
                if i + 1 < n && bytes[i + 1] == b'^' {
                    if let Some((label, end)) = parse_footnote_ref_inline(src, i) {
                        if let Some((id, sub_id)) = env.record_footnote_ref(label) {
                            flush_text(&mut text_buf, &mut toks);
                            toks.push(InlineTok::FootnoteRef { id, sub_id });
                            i = end;
                            continue;
                        }
                    }
                }
                if let Some((label_raw, url, title, end)) = parse_link_or_image(src, i, env) {
                    flush_text(&mut text_buf, &mut toks);
                    toks.push(InlineTok::LinkOpen { href: url, title });
                    let inner = tokenize_inline(&label_raw, depth + 1, env);
                    for it in inner {
                        toks.push(it.into_owned());
                    }
                    toks.push(InlineTok::LinkClose);
                    i = end;
                } else {
                    text_buf.push('[');
                    i += 1;
                }
            }
            _ => {
                // Bulk-scan clean text run via SIMD `find_md_inline_special`!
                let run_start = i;
                let run_end = match simd::find_md_inline_special(&bytes[i + 1..]) {
                    Some(rel) => i + 1 + rel,
                    None => n,
                };
                if text_buf.is_empty() {
                    toks.push(InlineTok::Text(Cow::Borrowed(&src[run_start..run_end])));
                } else {
                    text_buf.push_str(&src[run_start..run_end]);
                }
                i = run_end;
            }
        }
    }
    flush_text(&mut text_buf, &mut toks);

    process_delimiters(&mut toks, &mut delims);
    merge_adjacent_text(&mut toks);
    toks
}

fn merge_adjacent_text<'a>(toks: &mut Vec<InlineTok<'a>>) {
    if toks.len() < 2
        || !toks
            .windows(2)
            .any(|w| matches!(w, [InlineTok::Text(_), InlineTok::Text(_)]))
    {
        return;
    }
    let old = core::mem::take(toks);
    toks.reserve(old.len());
    for tok in old {
        if let InlineTok::Text(s) = tok {
            if let Some(InlineTok::Text(prev)) = toks.last_mut() {
                prev.to_mut().push_str(s.as_ref());
            } else {
                toks.push(InlineTok::Text(s));
            }
        } else {
            toks.push(tok);
        }
    }
}

enum AutoOrHtml {
    UrlLink(String),
    EmailLink(String),
    RawHtml(String),
}

fn parse_autolink_or_inline_html(src: &str, start: usize) -> Option<(AutoOrHtml, usize)> {
    let rem = &src[start..];
    let bytes = rem.as_bytes();
    if bytes.len() < 3 {
        return None;
    }
    // Autolink `<scheme:...>` or `<email@host>`
    if let Some(gt) = rem[1..].find('>') {
        let inner = &rem[1..1 + gt];
        if !inner.contains(['<', ' ', '\t', '\n']) {
            if let Some(colon) = inner.find(':') {
                let scheme = &inner[..colon];
                if scheme.len() >= 2
                    && scheme.as_bytes()[0].is_ascii_alphabetic()
                    && scheme
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-'))
                    && is_valid_md_url(inner)
                {
                    return Some((AutoOrHtml::UrlLink(inner.to_string()), start + 2 + gt));
                }
            }
            if inner.contains('@') && !inner.starts_with('@') && !inner.ends_with('@') {
                let parts: Vec<&str> = inner.split('@').collect();
                if parts.len() == 2 && parts[1].contains('.') && !parts[1].starts_with('.') {
                    return Some((AutoOrHtml::EmailLink(inner.to_string()), start + 2 + gt));
                }
            }
        }
    }
    // HTML comment / processing / decl / CDATA / tag
    if rem.starts_with("<!--") {
        if let Some(end) = rem[4..].find("-->") {
            return Some((AutoOrHtml::RawHtml(rem[..4 + end + 3].to_string()), start + 4 + end + 3));
        }
    } else if rem.starts_with("<?") {
        if let Some(end) = rem[2..].find("?>") {
            return Some((AutoOrHtml::RawHtml(rem[..2 + end + 2].to_string()), start + 2 + end + 2));
        }
    } else if rem.starts_with("<![CDATA[") {
        if let Some(end) = rem[9..].find("]]>") {
            return Some((AutoOrHtml::RawHtml(rem[..9 + end + 3].to_string()), start + 9 + end + 3));
        }
    } else if bytes[1] == b'/' || bytes[1].is_ascii_alphabetic() {
        let mut p = if bytes[1] == b'/' { 2 } else { 1 };
        if p < bytes.len() && bytes[p].is_ascii_alphabetic() {
            while p < bytes.len() && (bytes[p].is_ascii_alphanumeric() || bytes[p] == b'-') {
                p += 1;
            }
            let mut quote = 0u8;
            while p < bytes.len() {
                let c = bytes[p];
                if quote != 0 {
                    if c == quote {
                        quote = 0;
                    }
                } else if c == b'"' || c == b'\'' {
                    quote = c;
                } else if c == b'>' {
                    return Some((AutoOrHtml::RawHtml(rem[..=p].to_string()), start + p + 1));
                }
                p += 1;
            }
        }
    }
    None
}

fn parse_sub_sup_span(src: &str, start: usize, marker: u8) -> Option<(String, usize)> {
    let bytes = src.as_bytes();
    let n = bytes.len();
    if start + 2 >= n {
        return None;
    }
    let mut i = start + 1;
    while i < n {
        if bytes[i] == b'\\' && i + 1 < n {
            i += escape_step(bytes, i);
            continue;
        }
        if bytes[i] == marker {
            break;
        }
        i += 1;
    }
    if i >= n || i == start + 1 {
        return None;
    }
    let inner = &src[start + 1..i];
    // Reject unescaped whitespace inside
    let ib = inner.as_bytes();
    let mut k = 0usize;
    while k < ib.len() {
        if ib[k] == b'\\' && k + 1 < ib.len() {
            k += escape_step(ib, k);
            continue;
        }
        if ib[k].is_ascii_whitespace() {
            return None;
        }
        k += 1;
    }
    Some((unescape_sub_sup_string(inner), i + 1))
}

fn parse_footnote_ref_inline(src: &str, start: usize) -> Option<(&str, usize)> {
    let bytes = src.as_bytes();
    if start + 3 >= bytes.len() {
        return None;
    }
    let mut i = start + 2;
    while i < bytes.len() {
        if matches!(bytes[i], b' ' | b'\t' | b'\n') {
            return None;
        }
        if bytes[i] == b']' {
            break;
        }
        i += 1;
    }
    if i == start + 2 || i >= bytes.len() {
        return None;
    }
    Some((&src[start + 2..i], i + 1))
}

fn find_link_label_end(src: &str, open_bracket: usize) -> Option<usize> {
    let b = src.as_bytes();
    let n = b.len();
    let mut i = open_bracket + 1;
    let mut depth = 1usize;
    while i < n {
        match b[i] {
            b'\\' if i + 1 < n => i += escape_step(b, i),
            b'`' => {
                let mut tl = 0usize;
                while i + tl < n && b[i + tl] == b'`' {
                    tl += 1;
                }
                let mut j = i + tl;
                let mut matched = false;
                while j < n {
                    if b[j] == b'`' {
                        let mut cl = 0usize;
                        while j + cl < n && b[j + cl] == b'`' {
                            cl += 1;
                        }
                        if cl == tl {
                            i = j + cl;
                            matched = true;
                            break;
                        }
                        j += cl;
                    } else {
                        j += 1;
                    }
                }
                if !matched {
                    i += tl;
                }
            }
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn parse_link_or_image(
    src: &str,
    open_bracket: usize,
    env: &MdEnv,
) -> Option<(String, String, Option<String>, usize)> {
    let close_bracket = find_link_label_end(src, open_bracket)?;
    let label_raw = &src[open_bracket + 1..close_bracket];
    let after = &src[close_bracket + 1..];
    // 1. Inline link `[text](dest "title")`
    if let Some(after_paren) = after.strip_prefix('(') {
        let trimmed = after_paren.trim_start();
        if let Some(rem_empty) = trimmed.strip_prefix(')') {
            let consumed = src.len() - rem_empty.len();
            return Some((label_raw.to_string(), String::new(), None, consumed));
        }
        let (dest, after_dest) = parse_link_dest(trimmed)?;
        let after_ws = after_dest.trim_start();
        let (title, rem) = if after_ws.starts_with(')') {
            (None, after_ws)
        } else {
            let (t, r) = parse_link_title(after_ws)?;
            (Some(t), r.trim_start())
        };
        let rem_final = rem.strip_prefix(')')?;
        let url = unescape_md_string(&dest);
        if !is_valid_md_url(&url) {
            return None;
        }
        let consumed = src.len() - rem_final.len();
        return Some((
            label_raw.to_string(),
            url,
            title.map(|t| unescape_md_string(&t)),
            consumed,
        ));
    }
    // 2. Full / collapsed reference link `[text][ref]` or `[text][]`
    if after.starts_with('[') {
        if let Some(ref_end) = find_link_label_end(src, close_bracket + 1) {
            let ref_label = &src[close_bracket + 2..ref_end];
            let lookup = if ref_label.is_empty() {
                normalize_link_label(label_raw)
            } else {
                normalize_link_label(ref_label)
            };
            if let Some(def) = env.link_defs.get(&lookup) {
                if is_valid_md_url(&def.url) {
                    return Some((
                        label_raw.to_string(),
                        def.url.clone(),
                        def.title.clone(),
                        ref_end + 1,
                    ));
                }
            }
        }
    }
    // 3. Shortcut reference link `[text]`
    let lookup = normalize_link_label(label_raw);
    if let Some(def) = env.link_defs.get(&lookup) {
        if is_valid_md_url(&def.url) {
            return Some((
                label_raw.to_string(),
                def.url.clone(),
                def.title.clone(),
                close_bracket + 1,
            ));
        }
    }
    None
}

fn scan_delims(src: &str, start: usize, marker: u8) -> (usize, bool, bool) {
    let b = src.as_bytes();
    let mut end = start;
    while end < b.len() && b[end] == marker {
        end += 1;
    }
    let len = end - start;
    let prev_ch = src[..start].chars().next_back();
    let next_ch = src[end..].chars().next();
    let prev_ws = prev_ch.is_none_or(|c| c.is_whitespace());
    let next_ws = next_ch.is_none_or(|c| c.is_whitespace());
    let prev_punct = prev_ch.is_some_and(is_unicode_punct);
    let next_punct = next_ch.is_some_and(is_unicode_punct);

    let left_flanking = !next_ws && (!next_punct || prev_ws || prev_punct);
    let right_flanking = !prev_ws && (!prev_punct || next_ws || next_punct);

    let (can_open, can_close) = match marker {
        b'_' => (
            left_flanking && (!right_flanking || prev_punct),
            right_flanking && (!left_flanking || next_punct),
        ),
        _ => (left_flanking, right_flanking),
    };
    (len, can_open, can_close)
}

impl<'a> InlineTok<'a> {
    fn into_owned(self) -> InlineTok<'static> {
        match self {
            InlineTok::Text(c) => InlineTok::Text(Cow::Owned(c.into_owned())),
            InlineTok::SoftBreak => InlineTok::SoftBreak,
            InlineTok::HardBreak => InlineTok::HardBreak,
            InlineTok::Code(c) => InlineTok::Code(Cow::Owned(c.into_owned())),
            InlineTok::Html(c) => InlineTok::Html(Cow::Owned(c.into_owned())),
            InlineTok::OpenTag(t) => InlineTok::OpenTag(t),
            InlineTok::CloseTag(t) => InlineTok::CloseTag(t),
            InlineTok::LinkOpen { href, title } => InlineTok::LinkOpen { href, title },
            InlineTok::LinkClose => InlineTok::LinkClose,
            InlineTok::Image { src, alt, title } => InlineTok::Image { src, alt, title },
            InlineTok::FootnoteRef { id, sub_id } => InlineTok::FootnoteRef { id, sub_id },
        }
    }
}

fn process_delimiters<'a>(toks: &mut Vec<InlineTok<'a>>, delims: &mut Vec<Delim>) {
    if delims.is_empty() {
        return;
    }
    let mut opens: Vec<Vec<&'static str>> = vec![Vec::new(); toks.len()];
    let mut closes: Vec<Vec<&'static str>> = vec![Vec::new(); toks.len()];

    // Match `*`, `_`, `~~`, and `==` in a single left-to-right closer pass (CommonMark + markdown-it).
    let mut i = 0usize;
    while i < delims.len() {
        let marker = delims[i].marker;
        let is_pair2 = matches!(marker, b'~' | b'=');
        let min_len = if is_pair2 { 2 } else { 1 };
        if !delims[i].active || !delims[i].can_close || delims[i].len < min_len {
            i += 1;
            continue;
        }
        let mut found = None;
        let mut j = i;
        while j > 0 {
            j -= 1;
            let d = &delims[j];
            if !d.active || d.marker != marker || !d.can_open || d.len < min_len {
                continue;
            }
            if !is_pair2
                && (d.can_close || delims[i].can_open)
                && (d.len + delims[i].len) % 3 == 0
                && (d.len % 3 != 0 || delims[i].len % 3 != 0)
            {
                continue;
            }
            found = Some(j);
            break;
        }
        if let Some(open_idx) = found {
            let (use_len, tag) = if is_pair2 {
                (2, if marker == b'~' { "s" } else { "mark" })
            } else if delims[open_idx].len >= 2 && delims[i].len >= 2 {
                (2, "strong")
            } else {
                (1, "em")
            };
            delims[open_idx].len -= use_len;
            delims[i].len -= use_len;
            opens[delims[open_idx].tok_idx].insert(0, tag);
            closes[delims[i].tok_idx].push(tag);
            for k in (open_idx + 1)..i {
                delims[k].active = false;
            }
            if delims[open_idx].len < min_len {
                delims[open_idx].active = false;
            }
            if delims[i].len < min_len {
                delims[i].active = false;
                i += 1;
            }
        } else {
            i += 1;
        }
    }

    // Rebuild tokens with open/close tags replacing consumed delimiter characters
    let mut delim_remaining = vec![None::<usize>; toks.len()];
    for d in delims.iter() {
        if d.marker == b'~' || d.marker == b'=' || d.marker == b'*' || d.marker == b'_' {
            delim_remaining[d.tok_idx] = Some(d.len);
        }
    }
    let old = core::mem::take(toks);
    for (idx, tok) in old.into_iter().enumerate() {
        for &c_tag in &closes[idx] {
            toks.push(InlineTok::CloseTag(c_tag));
        }
        if let Some(rem) = delim_remaining[idx] {
            if rem > 0 {
                if let InlineTok::Text(ref s) = tok {
                    let slice = s.as_ref();
                    if rem <= slice.len() {
                        match s {
                            Cow::Borrowed(b) => toks.push(InlineTok::Text(Cow::Borrowed(&b[..rem]))),
                            Cow::Owned(o) => toks.push(InlineTok::Text(Cow::Owned(o[..rem].to_string()))),
                        }
                    } else {
                        let ch = slice.as_bytes()[0] as char;
                        toks.push(InlineTok::Text(Cow::Owned(core::iter::repeat_n(ch, rem).collect())));
                    }
                }
            }
        } else {
            toks.push(tok);
        }
        for &o_tag in &opens[idx] {
            toks.push(InlineTok::OpenTag(o_tag));
        }
    }
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn bench_markdown_render() {
        let mut md = String::from("# Spooky Markdown Engine\n\n");
        for i in 0..40 {
            md.push_str(&format!(
                "## Section {i}\n\n\
                Spooky renders **bold**, *italic*, ~~strike~~, ==mark==, `code_{i}`, and [Ghost docs](https://blog.spooky.sh/sec-{i}) plus autolink https://spooky.sh/p/{i}.\n\n\
                > Quoted insight number {i} with *nested* formatting &amp; entities.\n\n\
                - First bullet item with **emphasis**\n\
                - Second bullet item with `inline_code`\n\n\
                | Feature | Status | Score |\n\
                | :--- | :---: | ---: |\n\
                | SIMD | Active | {i} |\n\n"
            ));
        }
        for _ in 0..5 {
            black_box(render_markdown(black_box(&md)));
        }
        let iters = 300u32;
        let t0 = Instant::now();
        let mut acc = 0usize;
        for _ in 0..iters {
            acc = acc.wrapping_add(black_box(render_markdown(black_box(&md))).len());
        }
        black_box(acc);
        let ns = t0.elapsed().as_nanos() as f64 / iters as f64;
        let mbs = (md.len() as f64 / (1024.0 * 1024.0)) / (ns * 1e-9);
        eprintln!(
            "[bench:spooky-markdown] {:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)",
            "render_markdown (40-sec)"
        );
    }
}
