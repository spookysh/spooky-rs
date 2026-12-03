//! Pure, stateless single-pass HTML compute kernels for ghost-cf.

use std::borrow::Cow;

use spooky_simd as simd;

pub fn escape_html_basic(s: &str, out: &mut String) {
    let bytes = s.as_bytes();
    let mut last = 0usize;
    while let Some(rel) = simd::find_byte4(&bytes[last..], b'&', b'<', b'>', b'"') {
        let i = last + rel;
        if i > last {
            out.push_str(&s[last..i]);
        }
        let rep = match bytes[i] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => "&quot;",
        };
        out.push_str(rep);
        last = i + 1;
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
}

/// Exact Handlebars `escapeExpression` escaping for attribute/text safety.
pub fn escape_expression(s: &str, out: &mut String) {
    let bytes = s.as_bytes();
    let mut last = 0usize;
    while let Some(rel) = simd::find_escape_expression(&bytes[last..]) {
        let i = last + rel;
        if i > last {
            out.push_str(&s[last..i]);
        }
        let rep = match bytes[i] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#x27;",
            b'`' => "&#x60;",
            _ => "&#x3D;",
        };
        out.push_str(rep);
        last = i + 1;
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
}

/// Percent-encoding matching JavaScript `encodeURIComponent` with 128B LUT bulk-copying.
pub fn encode_uri_component(s: &str, out: &mut String) {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    const UNESCAPED: [bool; 128] = {
        let mut t = [false; 128];
        let mut b = 0usize;
        while b < 128 {
            let c = b as u8;
            t[b] = c.is_ascii_alphanumeric()
                || matches!(
                    c,
                    b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
                );
            b += 1;
        }
        t
    };
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut run_start = 0usize;
    while i < n {
        let b = bytes[i];
        if b < 128 && UNESCAPED[b as usize] {
            i += 1;
            continue;
        }
        if i > run_start {
            out.push_str(&s[run_start..i]);
        }
        let esc = [b'%', HEX[(b >> 4) as usize], HEX[(b & 0xf) as usize]];
        // SAFETY: `esc` contains only ASCII bytes.
        out.push_str(unsafe { core::str::from_utf8_unchecked(&esc) });
        i += 1;
        run_start = i;
    }
    if run_start < n {
        out.push_str(&s[run_start..]);
    }
}

#[inline]
fn named_entity(name: &[u8]) -> Option<&'static str> {
    if name.len() < 2 || name.len() > 6 {
        return None;
    }
    let mut lower = [0u8; 6];
    for (i, &b) in name.iter().enumerate() {
        lower[i] = b.to_ascii_lowercase();
    }
    match &lower[..name.len()] {
        b"nbsp" => Some(" "),
        b"amp" => Some("&"),
        b"lt" => Some("<"),
        b"gt" => Some(">"),
        b"quot" => Some("\""),
        b"apos" => Some("'"),
        b"mdash" => Some("\u{2014}"),
        b"ndash" => Some("\u{2013}"),
        b"hellip" => Some("\u{2026}"),
        b"lsquo" => Some("\u{2018}"),
        b"rsquo" => Some("\u{2019}"),
        b"ldquo" => Some("\u{201c}"),
        b"rdquo" => Some("\u{201d}"),
        b"copy" => Some("\u{00a9}"),
        b"reg" => Some("\u{00ae}"),
        b"trade" => Some("\u{2122}"),
        b"bull" => Some("\u{2022}"),
        b"middot" => Some("\u{00b7}"),
        _ => None,
    }
}

enum DecodedEntity<'a> {
    Empty,
    Char(char),
    Str(&'a str),
}

/// Attempts to parse an HTML entity starting at `bytes[amp] == b'&'`.
/// Matches `&(#x[0-9a-fA-F]+|#\d+|[a-zA-Z]+);`.
#[inline]
fn try_parse_entity<'a>(s: &'a str, amp: usize) -> Option<(usize, DecodedEntity<'a>)> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    let start = amp + 1;
    if start >= n {
        return None;
    }
    let mut i = start;
    if bytes[i] == b'#' {
        i += 1;
        if i >= n {
            return None;
        }
        if bytes[i] == b'x' || bytes[i] == b'X' {
            i += 1;
            let digits_start = i;
            let mut val: u32 = 0;
            let mut overflow = false;
            while i < n {
                let d = match bytes[i] {
                    b'0'..=b'9' => (bytes[i] - b'0') as u32,
                    b'a'..=b'f' => (bytes[i] - b'a' + 10) as u32,
                    b'A'..=b'F' => (bytes[i] - b'A' + 10) as u32,
                    _ => break,
                };
                if val > 0x10ffff {
                    overflow = true;
                } else {
                    val = (val << 4) | d;
                }
                i += 1;
            }
            if i > digits_start && i < n && bytes[i] == b';' {
                let decoded = if !overflow && val > 0 && val <= 0x10ffff {
                    char::from_u32(val)
                        .map(DecodedEntity::Char)
                        .unwrap_or(DecodedEntity::Empty)
                } else {
                    DecodedEntity::Empty
                };
                return Some((i + 1, decoded));
            }
            return None;
        } else {
            let digits_start = i;
            let mut val: u32 = 0;
            let mut overflow = false;
            while i < n && bytes[i].is_ascii_digit() {
                let d = (bytes[i] - b'0') as u32;
                if val > 0x10ffff {
                    overflow = true;
                } else {
                    val = val.saturating_mul(10).saturating_add(d);
                }
                i += 1;
            }
            if i > digits_start && i < n && bytes[i] == b';' {
                let decoded = if !overflow && val > 0 && val <= 0x10ffff {
                    char::from_u32(val)
                        .map(DecodedEntity::Char)
                        .unwrap_or(DecodedEntity::Empty)
                } else {
                    DecodedEntity::Empty
                };
                return Some((i + 1, decoded));
            }
            return None;
        }
    } else if bytes[i].is_ascii_alphabetic() {
        let name_start = i;
        i += 1;
        while i < n && bytes[i].is_ascii_alphabetic() {
            i += 1;
        }
        if i < n && bytes[i] == b';' {
            if let Some(rep) = named_entity(&bytes[name_start..i]) {
                return Some((i + 1, DecodedEntity::Str(rep)));
            }
            return Some((i + 1, DecodedEntity::Str(&s[amp..=i])));
        }
        return None;
    }
    None
}

#[inline]
fn memchr_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    simd::find_byte(haystack, needle)
}

#[inline]
fn eq_ignore_ascii_case(a: &[u8], b_lower: &[u8]) -> bool {
    a.len() == b_lower.len()
        && a.iter()
            .zip(b_lower.iter())
            .all(|(x, y)| x.to_ascii_lowercase() == *y)
}

#[inline]
fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

#[inline]
fn match_open_tag_name(bytes: &[u8], pos: usize, tag_lower: &[u8]) -> Option<usize> {
    let start = pos + 1;
    let end = start + tag_lower.len();
    if end > bytes.len() {
        return None;
    }
    if (bytes[start] | 0x20) != tag_lower[0] {
        return None;
    }
    if !eq_ignore_ascii_case(&bytes[start..end], tag_lower) {
        return None;
    }
    if end < bytes.len() && is_word_byte(bytes[end]) {
        return None;
    }
    Some(end)
}

fn find_closing_tag(bytes: &[u8], from: usize, tag_lower: &[u8]) -> Option<usize> {
    let mut i = from;
    let n = bytes.len();
    let tlen = tag_lower.len();
    while i + tlen + 3 <= n {
        let rel = memchr_byte(&bytes[i..], b'<')?;
        i += rel;
        if i + tlen + 3 <= n
            && bytes[i + 1] == b'/'
            && eq_ignore_ascii_case(&bytes[i + 2..i + 2 + tlen], tag_lower)
            && bytes[i + 2 + tlen] == b'>'
        {
            return Some(i + 3 + tlen);
        }
        i += 1;
    }
    None
}

fn find_comment_end(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    let n = bytes.len();
    while i + 3 <= n {
        let rel = memchr_byte(&bytes[i..], b'-')?;
        i += rel;
        if i + 3 <= n && bytes[i + 1] == b'-' && bytes[i + 2] == b'>' {
            return Some(i + 3);
        }
        i += 1;
    }
    None
}

/// Safe O(N) HTML entity decoder matching `src/content/gating.ts:decodeHtmlEntities`.
pub fn decode_html_entities(text: &str) -> String {
    let bytes = text.as_bytes();
    let Some(first_amp) = memchr_byte(bytes, b'&') else {
        return text.to_string();
    };
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..first_amp]);
    let mut i = first_amp;
    let n = bytes.len();
    while i < n {
        if bytes[i] == b'&' {
            if let Some((end, decoded)) = try_parse_entity(text, i) {
                match decoded {
                    DecodedEntity::Empty => {}
                    DecodedEntity::Char(c) => out.push(c),
                    DecodedEntity::Str(s) => out.push_str(s),
                }
                i = end;
                continue;
            }
            out.push('&');
            i += 1;
        } else {
            let start = i;
            if let Some(rel) = memchr_byte(&bytes[i..], b'&') {
                i += rel;
                out.push_str(&text[start..i]);
            } else {
                out.push_str(&text[start..]);
                break;
            }
        }
    }
    out
}

/// Bulk-copying streaming whitespace normalizer for `html_to_plaintext`:
///   .replace(/[ \t]+\n/g, "\n")
///   .replace(/\n[ \t]+/g, "\n")
///   .replace(/[ \t]+/g, " ")
///   .replace(/\n{3,}/g, "\n\n")
///   .trim()
struct PlaintextWriter {
    out: String,
    started: bool,
    pending_space: bool,
    pending_newlines: u8,
}

impl PlaintextWriter {
    fn new(cap: usize) -> Self {
        Self {
            out: String::with_capacity(cap),
            started: false,
            pending_space: false,
            pending_newlines: 0,
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.out.clear();
        self.started = false;
        self.pending_space = false;
        self.pending_newlines = 0;
    }

    #[inline]
    fn flush_pending(&mut self) {
        if self.pending_newlines > 0 {
            if self.pending_newlines == 1 {
                self.out.push('\n');
            } else {
                self.out.push_str("\n\n");
            }
            self.pending_newlines = 0;
            self.pending_space = false;
        } else if self.pending_space {
            self.out.push(' ');
            self.pending_space = false;
        }
    }

    #[inline]
    fn push_newline(&mut self) {
        if !self.started {
            return;
        }
        self.pending_space = false;
        if self.pending_newlines < 2 {
            self.pending_newlines += 1;
        }
    }

    #[inline]
    fn push_double_newline(&mut self) {
        if !self.started {
            return;
        }
        self.pending_space = false;
        self.pending_newlines = 2;
    }

    #[inline]
    fn push_char(&mut self, c: char) {
        match c {
            ' ' | '\t' => {
                if self.started && self.pending_newlines == 0 {
                    self.pending_space = true;
                }
            }
            '\n' => self.push_newline(),
            _ => {
                if !self.started && c.is_whitespace() {
                    return;
                }
                self.flush_pending();
                self.started = true;
                self.out.push(c);
            }
        }
    }

    /// Bulk-scans normal non-space/non-newline runs and copies entire slices at once.
    fn push_str(&mut self, s: &str) {
        let bytes = s.as_bytes();
        let n = bytes.len();
        let mut i = 0usize;

        if !self.started {
            let trimmed = s.trim_start();
            let skipped = n - trimmed.len();
            if skipped == n {
                return;
            }
            i = skipped;
        }

        while i < n {
            let b = bytes[i];
            if b == b' ' || b == b'\t' {
                if self.started && self.pending_newlines == 0 {
                    self.pending_space = true;
                }
                i += 1;
                while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
            } else if b == b'\n' {
                self.push_newline();
                i += 1;
                while i < n && bytes[i] == b'\n' {
                    self.push_newline();
                    i += 1;
                }
            } else {
                let run_start = i;
                let run_end = simd::find_plaintext_break(&bytes[i + 1..])
                    .map(|r| i + 1 + r)
                    .unwrap_or(n);
                self.flush_pending();
                self.started = true;
                self.out.push_str(&s[run_start..run_end]);
                i = run_end;
            }
        }
    }

    fn finish(mut self) -> String {
        let trimmed_len = self.out.trim_end().len();
        self.out.truncate(trimmed_len);
        self.out
    }
}

#[inline]
fn is_block_close_tag(name: &[u8]) -> bool {
    if name.is_empty() || name.len() > 10 {
        return false;
    }
    let mut lower = [0u8; 10];
    for (i, &b) in name.iter().enumerate() {
        lower[i] = b.to_ascii_lowercase();
    }
    matches!(
        &lower[..name.len()],
        b"p" | b"div"
            | b"h1"
            | b"h2"
            | b"h3"
            | b"h4"
            | b"h5"
            | b"h6"
            | b"li"
            | b"blockquote"
            | b"figure"
            | b"pre"
            | b"tr"
            | b"section"
            | b"article"
    )
}

#[inline]
fn is_br_tail(tail: &[u8]) -> bool {
    let mut k = 0;
    while k < tail.len() && tail[k].is_ascii_whitespace() {
        k += 1;
    }
    if k < tail.len() && tail[k] == b'/' {
        k += 1;
    }
    k == tail.len()
}

/// Single-pass O(N) HTML → plaintext extractor matching `src/content/gating.ts:htmlToPlaintext`.
pub fn html_to_plaintext(html: &str) -> String {
    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut w = PlaintextWriter::new((n / 2).max(64));
    let mut i = 0;

    while i < n {
        let b = bytes[i];
        if b == b'<' {
            if i + 4 <= n && &bytes[i..i + 4] == b"<!--" {
                if let Some(end) = find_comment_end(bytes, i + 4) {
                    i = end;
                    continue;
                }
            }
            if i + 1 < n && matches!(bytes[i + 1], b's' | b'S' | b'n' | b'N') {
                let skip_tag: Option<&[u8]> = if match_open_tag_name(bytes, i, b"script").is_some()
                {
                    Some(b"script")
                } else if match_open_tag_name(bytes, i, b"style").is_some() {
                    Some(b"style")
                } else if match_open_tag_name(bytes, i, b"noscript").is_some() {
                    Some(b"noscript")
                } else {
                    None
                };
                if let Some(tag) = skip_tag {
                    if let Some(rel_gt) = memchr_byte(&bytes[i + 1..], b'>') {
                        let after_open = i + 1 + rel_gt + 1;
                        if let Some(end) = find_closing_tag(bytes, after_open, tag) {
                            i = end;
                            continue;
                        }
                    }
                }
            }

            // Scan to `>` without crossing another `<` (so bare `<` before a later tag like `</p>` stays literal).
            if let Some(rel) = simd::find_byte2(&bytes[i + 1..], b'>', b'<') {
                let j = i + 1 + rel;
                if bytes[j] == b'>' {
                    let tag_inner = &bytes[i + 1..j];
                    let tag_end = j + 1;
                    if tag_inner.starts_with(b"/") && is_block_close_tag(&tag_inner[1..]) {
                        w.push_double_newline();
                    } else if tag_inner.len() >= 2
                        && (tag_inner[0] | 0x20) == b'b'
                        && (tag_inner[1] | 0x20) == b'r'
                        && is_br_tail(&tag_inner[2..])
                    {
                        w.push_double_newline();
                    }
                    i = tag_end;
                    continue;
                }
            }
            w.push_char('<');
            i += 1;
        } else if b == b'&' {
            if let Some((end, decoded)) = try_parse_entity(html, i) {
                match decoded {
                    DecodedEntity::Empty => {}
                    DecodedEntity::Char(c) => w.push_char(c),
                    DecodedEntity::Str(s) => w.push_str(s),
                }
                i = end;
            } else {
                w.push_char('&');
                i += 1;
            }
        } else if !w.started {
            let end = simd::find_byte2(&bytes[i + 1..], b'<', b'&')
                .map(|r| i + 1 + r)
                .unwrap_or(n);
            w.push_str(&html[i..end]);
            i = end;
        } else if b == b' ' || b == b'\t' {
            if w.pending_newlines == 0 {
                w.pending_space = true;
            }
            i += 1;
            while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
        } else if b == b'\n' {
            w.push_newline();
            i += 1;
            while i < n && bytes[i] == b'\n' {
                w.push_newline();
                i += 1;
            }
        } else {
            let run_start = i;
            let run_end = simd::advance_plaintext_verbatim(bytes, i);
            w.flush_pending();
            w.out.push_str(&html[run_start..run_end]);
            i = run_end;
        }
    }

    w.finish()
}

// ---------------------------------------------------------------------------------------------------------------
// Caption sanitizer (src/lib/sanitize-caption.ts)

#[inline]
fn match_caption_allowed_tag(lower: &[u8]) -> Option<&'static str> {
    match lower {
        b"a" => Some("a"),
        b"b" => Some("b"),
        b"br" => Some("br"),
        b"code" => Some("code"),
        b"em" => Some("em"),
        b"i" => Some("i"),
        b"span" => Some("span"),
        b"strong" => Some("strong"),
        b"u" => Some("u"),
        _ => None,
    }
}

#[inline]
fn match_caption_allowed_attr(tag: &str, lower: &[u8]) -> Option<&'static str> {
    match tag {
        "a" => match lower {
            b"href" => Some("href"),
            b"target" => Some("target"),
            b"rel" => Some("rel"),
            b"title" => Some("title"),
            b"class" => Some("class"),
            _ => None,
        },
        "span" => match lower {
            b"class" => Some("class"),
            _ => None,
        },
        _ => None,
    }
}

fn is_safe_href(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') || trimmed.starts_with('#') {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_alphabetic() {
        return true;
    }
    let mut i = 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b':' {
            let scheme = &bytes[..i];
            return eq_ignore_ascii_case(scheme, b"http")
                || eq_ignore_ascii_case(scheme, b"https")
                || eq_ignore_ascii_case(scheme, b"mailto");
        }
        if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'.' || b == b'-') {
            return true;
        }
        i += 1;
    }
    true
}

fn strip_dangerous_blocks(raw: &str) -> Cow<'_, str> {
    let bytes = raw.as_bytes();
    let n = bytes.len();
    let mut out = String::new();
    let mut cursor = 0usize;
    let mut i = 0usize;

    while i < n {
        let Some(rel) = memchr_byte(&bytes[i..], b'<') else {
            break;
        };
        i += rel;
        if i + 1 < n {
            let tag: Option<&[u8]> = match bytes[i + 1] | 0x20 {
                b's' => {
                    if match_open_tag_name(bytes, i, b"script").is_some() {
                        Some(b"script")
                    } else if match_open_tag_name(bytes, i, b"style").is_some() {
                        Some(b"style")
                    } else {
                        None
                    }
                }
                b'i' if match_open_tag_name(bytes, i, b"iframe").is_some() => Some(b"iframe"),
                b'o' if match_open_tag_name(bytes, i, b"object").is_some() => Some(b"object"),
                b'e' if match_open_tag_name(bytes, i, b"embed").is_some() => Some(b"embed"),
                _ => None,
            };
            if let Some(t) = tag {
                if let Some(rel_gt) = memchr_byte(&bytes[i + 1..], b'>') {
                    let after_open = i + 1 + rel_gt + 1;
                    if let Some(end) = find_closing_tag(bytes, after_open, t) {
                        if out.is_empty() {
                            out.reserve(n);
                        }
                        out.push_str(&raw[cursor..i]);
                        cursor = end;
                        i = end;
                        continue;
                    }
                }
            }
        }
        i += 1;
    }
    if cursor == 0 {
        return Cow::Borrowed(raw);
    }
    out.push_str(&raw[cursor..]);
    Cow::Owned(out)
}

struct SmallTagStack {
    inline: [&'static str; 16],
    len: usize,
    overflow: Vec<&'static str>,
}

impl SmallTagStack {
    #[inline]
    fn new() -> Self {
        Self {
            inline: [""; 16],
            len: 0,
            overflow: Vec::new(),
        }
    }

    #[inline]
    fn push(&mut self, tag: &'static str) {
        if self.overflow.is_empty() && self.len < 16 {
            self.inline[self.len] = tag;
            self.len += 1;
        } else {
            if self.overflow.is_empty() {
                self.overflow.extend_from_slice(&self.inline[..self.len]);
            }
            self.overflow.push(tag);
        }
    }

    #[inline]
    fn pop(&mut self) -> Option<&'static str> {
        if !self.overflow.is_empty() {
            let v = self.overflow.pop();
            self.len = self.overflow.len();
            v
        } else if self.len > 0 {
            self.len -= 1;
            Some(self.inline[self.len])
        } else {
            None
        }
    }

    #[inline]
    fn rposition(&self, tag: &str) -> Option<usize> {
        if !self.overflow.is_empty() {
            self.overflow.iter().rposition(|&t| t == tag)
        } else {
            self.inline[..self.len].iter().rposition(|&t| t == tag)
        }
    }

    #[inline]
    fn current_len(&self) -> usize {
        if !self.overflow.is_empty() {
            self.overflow.len()
        } else {
            self.len
        }
    }
}

pub fn sanitize_caption_html(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    let cleaned = strip_dangerous_blocks(raw);
    let s = cleaned.as_ref();
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n);
    let mut open_stack = SmallTagStack::new();
    let mut i = 0usize;

    while i < n {
        let Some(rel_lt) = memchr_byte(&bytes[i..], b'<') else {
            out.push_str(&s[i..]);
            break;
        };
        let lt = i + rel_lt;
        if lt > i {
            out.push_str(&s[i..lt]);
        }
        let Some(rel_gt) = memchr_byte(&bytes[lt + 1..], b'>') else {
            escape_expression(&s[lt..], &mut out);
            break;
        };
        let gt = lt + 1 + rel_gt;
        let token = s[lt + 1..gt].trim();
        i = gt + 1;

        if token.is_empty() || token.starts_with('!') || token.starts_with('?') {
            continue;
        }
        let is_close = token.starts_with('/');
        let tb = token.as_bytes();
        let mut p = if is_close { 1 } else { 0 };
        while p < tb.len() && tb[p].is_ascii_whitespace() {
            p += 1;
        }
        if p >= tb.len() || !tb[p].is_ascii_alphabetic() {
            continue;
        }
        let name_start = p;
        while p < tb.len() && tb[p].is_ascii_alphanumeric() {
            p += 1;
        }
        let tag_len = p - name_start;
        if tag_len > 6 {
            continue;
        }
        let mut tag_buf = [0u8; 6];
        for (k, &b) in tb[name_start..p].iter().enumerate() {
            tag_buf[k] = b.to_ascii_lowercase();
        }
        let Some(static_tag) = match_caption_allowed_tag(&tag_buf[..tag_len]) else {
            continue;
        };

        if is_close {
            if let Some(idx) = open_stack.rposition(static_tag) {
                while open_stack.current_len() > idx {
                    let popped = open_stack.pop().unwrap();
                    out.push_str("</");
                    out.push_str(popped);
                    out.push('>');
                }
            }
            continue;
        }

        let attr_str = token[p..].strip_suffix('/').unwrap_or(&token[p..]);
        out.push('<');
        out.push_str(static_tag);

        if (static_tag == "a" || static_tag == "span") && !attr_str.trim().is_empty() {
            let ab = attr_str.as_bytes();
            let an = ab.len();
            let mut k = 0usize;
            while k < an {
                let c = ab[k];
                if !(c.is_ascii_alphabetic() || c == b'_' || c == b':') {
                    k += 1;
                    continue;
                }
                let a_start = k;
                k += 1;
                while k < an
                    && (ab[k].is_ascii_alphanumeric()
                        || ab[k] == b'_'
                        || ab[k] == b'.'
                        || ab[k] == b':'
                        || ab[k] == b'-')
                {
                    k += 1;
                }
                let a_end = k;
                let mut val = "";
                let mut m = k;
                while m < an && ab[m].is_ascii_whitespace() {
                    m += 1;
                }
                if m < an && ab[m] == b'=' {
                    m += 1;
                    while m < an && ab[m].is_ascii_whitespace() {
                        m += 1;
                    }
                    if m < an && (ab[m] == b'"' || ab[m] == b'\'') {
                        let q = ab[m];
                        let vs = m + 1;
                        if let Some(rel_q) = memchr_byte(&ab[vs..], q) {
                            val = &attr_str[vs..vs + rel_q];
                            k = vs + rel_q + 1;
                        }
                    } else if m < an
                        && !ab[m].is_ascii_whitespace()
                        && !matches!(ab[m], b'"' | b'\'' | b'=' | b'<' | b'>' | b'`')
                    {
                        let vs = m;
                        while m < an
                            && !ab[m].is_ascii_whitespace()
                            && !matches!(ab[m], b'"' | b'\'' | b'=' | b'<' | b'>' | b'`')
                        {
                            m += 1;
                        }
                        val = &attr_str[vs..m];
                        k = m;
                    }
                }
                let raw_name = &ab[a_start..a_end];
                if raw_name.len() <= 6 {
                    let mut nbuf = [0u8; 6];
                    for (idx, &b) in raw_name.iter().enumerate() {
                        nbuf[idx] = b.to_ascii_lowercase();
                    }
                    if let Some(lname) = match_caption_allowed_attr(static_tag, &nbuf[..raw_name.len()]) {
                        if lname == "href" && !is_safe_href(val) {
                            continue;
                        }
                        out.push(' ');
                        out.push_str(lname);
                        out.push_str("=\"");
                        escape_expression(val, &mut out);
                        out.push('"');
                    }
                }
            }
        }

        out.push('>');
        if static_tag != "br" && !token.ends_with('/') {
            open_stack.push(static_tag);
        }
    }

    while let Some(popped) = open_stack.pop() {
        out.push_str("</");
        out.push_str(popped);
        out.push('>');
    }
    out
}

// ---------------------------------------------------------------------------------------------------------------
// HTML-aware downsize (src/theme/helpers/core/util.ts)

#[inline]
fn is_void_tag(tag: &[u8]) -> bool {
    matches!(
        tag,
        b"area"
            | b"base"
            | b"br"
            | b"col"
            | b"embed"
            | b"hr"
            | b"img"
            | b"input"
            | b"link"
            | b"meta"
            | b"param"
            | b"source"
            | b"track"
            | b"wbr"
    )
}

fn safe_slice_text(text: &str, max_chars: usize, char_len: usize) -> &str {
    if max_chars == 0 {
        return "";
    }
    let byte_end = if char_len == text.len() {
        // Pure ASCII: 1 byte == 1 char.
        max_chars.min(text.len())
    } else {
        let mut end = text.len();
        for (idx, (b_idx, _)) in text.char_indices().enumerate() {
            if idx == max_chars {
                end = b_idx;
                break;
            }
        }
        end
    };
    if byte_end == text.len() {
        return text;
    }
    let sliced = &text[..byte_end];
    if let Some(amp) = sliced.rfind('&') {
        if memchr_byte(&sliced.as_bytes()[amp..], b';').is_none() {
            let rest = &text[byte_end..];
            if let Some(semi) = memchr_byte(rest.as_bytes(), b';') {
                if semi <= 10 {
                    let ok = sliced[amp + 1..]
                        .bytes()
                        .chain(rest[..semi].bytes())
                        .all(|b| b.is_ascii_alphanumeric() || b == b'#');
                    if ok && (sliced.len() - (amp + 1) + semi) > 0 {
                        return &sliced[..amp];
                    }
                }
            }
        }
    }
    sliced
}

enum SmallTagName {
    Inline([u8; 24], u8),
    Heap(String),
}

impl SmallTagName {
    #[inline]
    fn from_lower_bytes(b: &[u8]) -> Self {
        if b.len() <= 24 {
            let mut buf = [0u8; 24];
            buf[..b.len()].copy_from_slice(b);
            Self::Inline(buf, b.len() as u8)
        } else {
            Self::Heap(String::from_utf8(b.to_vec()).unwrap())
        }
    }

    #[inline]
    fn as_bytes(&self) -> &[u8] {
        match self {
            Self::Inline(buf, len) => &buf[..*len as usize],
            Self::Heap(s) => s.as_bytes(),
        }
    }

    #[inline]
    fn as_str(&self) -> &str {
        match self {
            Self::Inline(buf, len) => unsafe { core::str::from_utf8_unchecked(&buf[..*len as usize]) },
            Self::Heap(s) => s.as_str(),
        }
    }
}

pub fn downsize_html(html: &str, words: u32, characters: u32) -> String {
    let words_limit = words as usize;
    let chars_limit = if words_limit == 0 {
        characters as usize
    } else {
        0
    };
    if words_limit == 0 && chars_limit == 0 {
        return html.to_string();
    }

    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut out = String::with_capacity(n.min(1024));
    let mut stack: Vec<SmallTagName> = Vec::with_capacity(8);
    let mut word_count = 0usize;
    let mut char_count = 0usize;
    let mut done = false;
    let mut i = 0usize;

    while i < n && !done {
        if bytes[i] == b'<' {
            let mut j = i + 1;
            let mut quote = 0u8;
            while j < n {
                if quote != 0 {
                    if let Some(rel) = memchr_byte(&bytes[j..], quote) {
                        j += rel + 1;
                        quote = 0;
                    } else {
                        j = n;
                        break;
                    }
                } else if let Some(rel) = simd::find_byte3(&bytes[j..], b'>', b'"', b'\'') {
                    j += rel;
                    let ch = bytes[j];
                    j += 1;
                    if ch == b'>' {
                        break;
                    }
                    quote = ch;
                } else {
                    j = n;
                    break;
                }
            }
            let tok = &html[i..j];
            i = j;

            if tok.len() > 1 && tok.ends_with('>') {
                let tb = tok.as_bytes();
                let mut p = 1;
                while p < tb.len() && tb[p].is_ascii_whitespace() {
                    p += 1;
                }
                let is_close = if p < tb.len() && tb[p] == b'/' {
                    p += 1;
                    while p < tb.len() && tb[p].is_ascii_whitespace() {
                        p += 1;
                    }
                    true
                } else {
                    false
                };
                let ns = p;
                while p < tb.len() && (tb[p].is_ascii_alphanumeric() || tb[p] == b'-') {
                    p += 1;
                }
                if p > ns {
                    let raw_name = &tb[ns..p];
                    if raw_name.len() <= 24 {
                        let mut lbuf = [0u8; 24];
                        for (idx, &b) in raw_name.iter().enumerate() {
                            lbuf[idx] = b.to_ascii_lowercase();
                        }
                        let name_bytes = &lbuf[..raw_name.len()];
                        if is_close {
                            if let Some(idx) = stack.iter().rposition(|t| t.as_bytes() == name_bytes)
                            {
                                stack.truncate(idx);
                            }
                        } else if !is_void_tag(name_bytes) && !tok.ends_with("/>") {
                            stack.push(SmallTagName::from_lower_bytes(name_bytes));
                        }
                    } else {
                        let name = tok[ns..p].to_ascii_lowercase();
                        if is_close {
                            if let Some(idx) =
                                stack.iter().rposition(|t| t.as_bytes() == name.as_bytes())
                            {
                                stack.truncate(idx);
                            }
                        } else if !tok.ends_with("/>") {
                            stack.push(SmallTagName::Heap(name));
                        }
                    }
                }
                out.push_str(tok);
                continue;
            }
            process_downsize_text(
                tok,
                words_limit,
                chars_limit,
                &mut word_count,
                &mut char_count,
                &mut done,
                &mut out,
            );
        } else {
            let next = memchr_byte(&bytes[i..], b'<').map(|r| i + r).unwrap_or(n);
            let tok = &html[i..next];
            i = next;
            process_downsize_text(
                tok,
                words_limit,
                chars_limit,
                &mut word_count,
                &mut char_count,
                &mut done,
                &mut out,
            );
        }
    }

    for tag in stack.iter().rev() {
        out.push_str("</");
        out.push_str(tag.as_str());
        out.push('>');
    }
    out
}

#[inline]
fn is_ascii_ws(b: u8) -> bool {
    b == b' ' || (b >= 0x09 && b <= 0x0d)
}

fn process_downsize_text(
    tok: &str,
    words_limit: usize,
    chars_limit: usize,
    word_count: &mut usize,
    char_count: &mut usize,
    done: &mut bool,
    out: &mut String,
) {
    if words_limit > 0 {
        let tb = tok.as_bytes();
        let tn = tb.len();
        let mut k = 0usize;
        while k < tn {
            let (is_ws, mut end) = if tb[k] < 0x80 {
                (is_ascii_ws(tb[k]), k + 1)
            } else {
                let ch = tok[k..].chars().next().unwrap();
                (ch.is_whitespace(), k + ch.len_utf8())
            };
            while end < tn {
                if is_ws {
                    let rel = simd::find_ascii_non_ws_or_non_ascii(&tb[end..]);
                    match rel {
                        None => {
                            end = tn;
                            break;
                        }
                        Some(r) => {
                            end += r;
                            if tb[end] >= 0x80 {
                                let ch = tok[end..].chars().next().unwrap();
                                if ch.is_whitespace() {
                                    end += ch.len_utf8();
                                    continue;
                                }
                            }
                            break;
                        }
                    }
                } else {
                    let rel = simd::find_ascii_ws_or_non_ascii(&tb[end..]);
                    match rel {
                        None => {
                            end = tn;
                            break;
                        }
                        Some(r) => {
                            end += r;
                            if tb[end] >= 0x80 {
                                let ch = tok[end..].chars().next().unwrap();
                                if !ch.is_whitespace() {
                                    end += ch.len_utf8();
                                    continue;
                                }
                            }
                            break;
                        }
                    }
                }
            }
            if *word_count >= words_limit {
                *done = true;
                return;
            }
            if !is_ws {
                *word_count += 1;
            }
            out.push_str(&tok[k..end]);
            k = end;
        }
    } else if chars_limit > 0 {
        let left = chars_limit - *char_count;
        let len = simd::count_utf8_chars(tok.as_bytes());
        if len >= left {
            out.push_str(safe_slice_text(tok, left, len));
            *char_count = chars_limit;
            *done = true;
        } else {
            out.push_str(tok);
            *char_count += len;
        }
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Reading time (src/content/serialize.ts)

#[inline]
fn is_cjk_char(c: char) -> bool {
    matches!(
        c,
        '\u{3040}'..='\u{309F}'      // Hiragana
            | '\u{30A0}'..='\u{30FF}' // Katakana
            | '\u{3400}'..='\u{4DBF}' // CJK Unified Ideographs Extension A
            | '\u{4E00}'..='\u{9FFF}' // CJK Unified Ideographs
            | '\u{F900}'..='\u{FAFF}' // CJK Compatibility Ideographs
            | '\u{AC00}'..='\u{D7AF}' // Hangul Syllables
            | '\u{FF66}'..='\u{FF9F}' // Halfwidth Katakana
    )
}

#[inline]
fn is_non_ascii_word_char(c: char) -> bool {
    matches!(
        c,
        '\u{00C0}'..='\u{00FF}' | '\u{0392}'..='\u{03C9}' | '\u{0410}'..='\u{04F9}'
    )
}

/// O(1) closed-form image reading seconds: 12, 11, 10, ..., 4, 3, 3, ...
#[inline]
fn image_reading_seconds(image_count: u32) -> f64 {
    let n = image_count.min(10) as u64;
    let first_ten = n * (25 - n) / 2;
    let rest = image_count.saturating_sub(10) as u64 * 3;
    (first_ten + rest) as f64
}

#[inline]
fn count_reading_span(
    html: &str,
    mut i: usize,
    end: usize,
    word_count: &mut u64,
    cjk_count: &mut u64,
    in_word: &mut bool,
) {
    let bytes = &html.as_bytes()[..end];
    while i < end {
        simd::scan_ascii_words_until_tag_or_utf8(bytes, &mut i, word_count, in_word);
        if i >= end {
            break;
        }
        if bytes[i] == b'<' {
            *in_word = false;
            i += 1;
        } else {
            while i < end && bytes[i] >= 0x80 {
                let ch = html[i..end].chars().next().unwrap();
                if is_cjk_char(ch) {
                    *cjk_count += 1;
                    *in_word = false;
                } else if is_non_ascii_word_char(ch) {
                    if !*in_word {
                        *word_count += 1;
                        *in_word = true;
                    }
                } else {
                    *in_word = false;
                }
                i += ch.len_utf8();
            }
        }
    }
}

/// Fast single-pass O(N) CJK-aware reading-minutes calculator.
/// Counts Latin/non-CJK words at 275 words/minute and CJK characters at 500 characters/minute.
pub fn reading_minutes(html: &str, additional_images: u32) -> u32 {
    if html.is_empty() {
        return 0;
    }
    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut image_count: u32 = additional_images;
    let mut word_count: u64 = 0;
    let mut cjk_count: u64 = 0;
    let mut in_word = false;

    while i < n {
        simd::scan_ascii_words_until_tag_or_utf8(bytes, &mut i, &mut word_count, &mut in_word);
        if i >= n {
            break;
        }
        let b = bytes[i];
        if b == b'<' {
            if let Some(rel_gt) = memchr_byte(&bytes[i + 1..], b'>') {
                if match_open_tag_name(bytes, i, b"img").is_some() {
                    image_count = image_count.saturating_add(1);
                }
                in_word = false;
                i = i + 1 + rel_gt + 1;
                continue;
            }
            in_word = false;
            i += 1;
        } else {
            // Tight inner loop over multi-byte UTF-8 runs before returning to 16-byte ASCII SIMD.
            while i < n && bytes[i] >= 0x80 {
                let ch = html[i..].chars().next().unwrap();
                if is_cjk_char(ch) {
                    cjk_count += 1;
                    in_word = false;
                } else if is_non_ascii_word_char(ch) {
                    if !in_word {
                        word_count += 1;
                        in_word = true;
                    }
                } else {
                    in_word = false;
                }
                i += ch.len_utf8();
            }
        }
    }

    let seconds = (word_count as f64) / (275.0 / 60.0)
        + (cjk_count as f64) / (500.0 / 60.0)
        + image_reading_seconds(image_count);
    ((seconds / 60.0) + 0.5).floor() as u32
}

/// Fused single-pass HTML -> `(plaintext, reading_minutes)` with 100% parity to calling
/// `html_to_plaintext(html)` and `reading_minutes(html, additional_images)` separately.
pub fn plaintext_and_reading_minutes(html: &str, additional_images: u32) -> (String, u32) {
    if html.is_empty() {
        return (String::new(), 0);
    }
    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut w = PlaintextWriter::new((n / 2).max(64));
    let mut image_count: u32 = additional_images;
    let mut word_count: u64 = 0;
    let mut cjk_count: u64 = 0;
    let mut in_word = false;
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'<' {
            if i + 4 <= n && &bytes[i..i + 4] == b"<!--" {
                if let Some(end) = find_comment_end(bytes, i + 4) {
                    // Preserve exact `reading_minutes` semantics if a comment contained `<img` or text after `>`
                    let mut p = i;
                    while p < end {
                        if bytes[p] == b'<' {
                            if let Some(rel_gt) = memchr_byte(&bytes[p + 1..end], b'>') {
                                if match_open_tag_name(bytes, p, b"img").is_some() {
                                    image_count = image_count.saturating_add(1);
                                }
                                in_word = false;
                                p = p + 1 + rel_gt + 1;
                                continue;
                            }
                            in_word = false;
                            p += 1;
                        } else {
                            let next_lt = memchr_byte(&bytes[p..end], b'<').map(|r| p + r).unwrap_or(end);
                            count_reading_span(html, p, next_lt, &mut word_count, &mut cjk_count, &mut in_word);
                            p = next_lt;
                        }
                    }
                    i = end;
                    continue;
                }
            }
            if i + 1 < n && matches!(bytes[i + 1], b's' | b'S' | b'n' | b'N') {
                let skip_tag: Option<&[u8]> = if match_open_tag_name(bytes, i, b"script").is_some()
                {
                    Some(b"script")
                } else if match_open_tag_name(bytes, i, b"style").is_some() {
                    Some(b"style")
                } else if match_open_tag_name(bytes, i, b"noscript").is_some() {
                    Some(b"noscript")
                } else {
                    None
                };
                if let Some(tag) = skip_tag {
                    if let Some(rel_gt) = memchr_byte(&bytes[i + 1..], b'>') {
                        let after_open = i + 1 + rel_gt + 1;
                        if let Some(end) = find_closing_tag(bytes, after_open, tag) {
                            in_word = false;
                            let mut p = after_open;
                            while p < end {
                                if bytes[p] == b'<' {
                                    if let Some(rgt) = memchr_byte(&bytes[p + 1..end], b'>') {
                                        if match_open_tag_name(bytes, p, b"img").is_some() {
                                            image_count = image_count.saturating_add(1);
                                        }
                                        in_word = false;
                                        p = p + 1 + rgt + 1;
                                        continue;
                                    }
                                    in_word = false;
                                    p += 1;
                                } else {
                                    let nlt = memchr_byte(&bytes[p..end], b'<').map(|r| p + r).unwrap_or(end);
                                    count_reading_span(html, p, nlt, &mut word_count, &mut cjk_count, &mut in_word);
                                    p = nlt;
                                }
                            }
                            i = end;
                            continue;
                        }
                    }
                }
            }

            if let Some(rel) = simd::find_byte2(&bytes[i + 1..], b'>', b'<') {
                let j = i + 1 + rel;
                if bytes[j] == b'>' {
                    let tag_inner = &bytes[i + 1..j];
                    let tag_end = j + 1;
                    if match_open_tag_name(bytes, i, b"img").is_some() {
                        image_count = image_count.saturating_add(1);
                    }
                    in_word = false;
                    if tag_inner.starts_with(b"/") && is_block_close_tag(&tag_inner[1..]) {
                        w.push_double_newline();
                    } else if tag_inner.len() >= 2
                        && (tag_inner[0] | 0x20) == b'b'
                        && (tag_inner[1] | 0x20) == b'r'
                        && is_br_tail(&tag_inner[2..])
                    {
                        w.push_double_newline();
                    }
                    i = tag_end;
                    continue;
                }
            }
            // Bare `<` followed by another `<` before `>` — `reading_minutes` scans to the next `>` if any!
            // Fall back to exact `reading_minutes` for this unusual malformed HTML case.
            let pt = html_to_plaintext(html);
            let rt = reading_minutes(html, additional_images);
            return (pt, rt);
        } else if b == b'&' {
            let start = i;
            if let Some((end, decoded)) = try_parse_entity(html, i) {
                count_reading_span(html, start, end, &mut word_count, &mut cjk_count, &mut in_word);
                match decoded {
                    DecodedEntity::Empty => {}
                    DecodedEntity::Char(c) => w.push_char(c),
                    DecodedEntity::Str(s) => w.push_str(s),
                }
                i = end;
            } else {
                in_word = false;
                w.push_char('&');
                i += 1;
            }
        } else if !w.started {
            let end = simd::find_byte2(&bytes[i + 1..], b'<', b'&')
                .map(|r| i + 1 + r)
                .unwrap_or(n);
            count_reading_span(html, i, end, &mut word_count, &mut cjk_count, &mut in_word);
            w.push_str(&html[i..end]);
            i = end;
        } else if b == b' ' || b == b'\t' {
            in_word = false;
            if w.pending_newlines == 0 {
                w.pending_space = true;
            }
            i += 1;
            while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                i += 1;
            }
        } else if b == b'\n' {
            in_word = false;
            w.push_newline();
            i += 1;
            while i < n && bytes[i] == b'\n' {
                w.push_newline();
                i += 1;
            }
        } else {
            let run_start = i;
            let run_end = simd::advance_plaintext_verbatim(bytes, i);
            count_reading_span(html, run_start, run_end, &mut word_count, &mut cjk_count, &mut in_word);
            w.flush_pending();
            w.out.push_str(&html[run_start..run_end]);
            i = run_end;
        }
    }

    let seconds = (word_count as f64) / (275.0 / 60.0)
        + (cjk_count as f64) / (500.0 / 60.0)
        + image_reading_seconds(image_count);
    let mins = ((seconds / 60.0) + 0.5).floor() as u32;
    (w.finish(), mins)
}

// ---------------------------------------------------------------------------------------------------------------
// Full HTML5 strict entity decoder (`entities.decodeHTMLStrict`) + Ghost slugify helpers

const HTML_DECODE_TREE_BYTES: &[u8] = include_bytes!("html_entities.bin");

#[inline]
fn tree_u16(idx: usize) -> u16 {
    let off = idx * 2;
    u16::from_le_bytes([HTML_DECODE_TREE_BYTES[off], HTML_DECODE_TREE_BYTES[off + 1]])
}

#[inline]
fn replace_html_codepoint(cp: u32) -> char {
    if (0xD800..=0xDFFF).contains(&cp) || cp > 0x10FFFF {
        return '\u{FFFD}';
    }
    let mapped = match cp {
        0 => 0xFFFD,
        128 => 8364,
        130 => 8218,
        131 => 402,
        132 => 8222,
        133 => 8230,
        134 => 8224,
        135 => 8225,
        136 => 710,
        137 => 8240,
        138 => 352,
        139 => 8249,
        140 => 338,
        142 => 381,
        145 => 8216,
        146 => 8217,
        147 => 8220,
        148 => 8221,
        149 => 8226,
        150 => 8211,
        151 => 8212,
        152 => 732,
        153 => 8482,
        154 => 353,
        155 => 8250,
        156 => 339,
        158 => 382,
        159 => 376,
        _ => cp,
    };
    char::from_u32(mapped).unwrap_or('\u{FFFD}')
}

#[inline]
fn determine_branch(current: u16, node_index: usize, ch: u8) -> isize {
    const BRANCH_LENGTH: u16 = 0x1F80;
    const JUMP_TABLE: u16 = 0x007F;
    let branch_count = ((current & BRANCH_LENGTH) >> 7) as usize;
    let jump_offset = (current & JUMP_TABLE) as usize;
    if branch_count == 0 {
        return if jump_offset != 0 && (ch as usize) == jump_offset {
            node_index as isize
        } else {
            -1
        };
    }
    if jump_offset != 0 {
        let ch_u = ch as usize;
        if ch_u < jump_offset || ch_u >= jump_offset + branch_count {
            return -1;
        }
        return (tree_u16(node_index + (ch_u - jump_offset)) as isize) - 1;
    }
    let packed_slots = (branch_count + 1) >> 1;
    let mut lo = 0isize;
    let mut hi = (branch_count as isize) - 1;
    while lo <= hi {
        let mid = ((lo + hi) >> 1) as usize;
        let slot = mid >> 1;
        let packed = tree_u16(node_index + slot);
        let mid_key = ((packed >> ((mid & 1) * 8)) & 0xff) as u8;
        if mid_key < ch {
            lo = (mid as isize) + 1;
        } else if mid_key > ch {
            hi = (mid as isize) - 1;
        } else {
            return tree_u16(node_index + packed_slots + mid) as isize;
        }
    }
    -1
}

#[inline]
fn emit_tree_value(result_idx: usize, value_len: u16, out: &mut String) {
    const VALUE_LENGTH: u16 = 0xC000;
    const FLAG13: u16 = 0x2000;
    let u1 = if value_len == 1 {
        (tree_u16(result_idx) & !(VALUE_LENGTH | FLAG13)) as u32
    } else {
        tree_u16(result_idx + 1) as u32
    };
    if value_len == 3 {
        let u2 = tree_u16(result_idx + 2) as u32;
        if (0xD800..=0xDBFF).contains(&u1) && (0xDC00..=0xDFFF).contains(&u2) {
            let cp = 0x10000 + (((u1 - 0xD800) << 10) | (u2 - 0xDC00));
            out.push(replace_html_codepoint(cp));
            return;
        }
        out.push(replace_html_codepoint(u1));
        out.push(replace_html_codepoint(u2));
        return;
    }
    out.push(replace_html_codepoint(u1));
}

/// Attempts to parse a strict HTML5 character reference starting at `bytes[amp] == b'&'`.
/// Returns `Some(end_byte_index)` after appending decoded UTF-8 character(s) to `out`.
pub fn try_decode_entity_strict(bytes: &[u8], amp: usize, out: &mut String) -> Option<usize> {
    const VALUE_LENGTH: u16 = 0xC000;
    const FLAG13: u16 = 0x2000;
    const BRANCH_LENGTH: u16 = 0x1F80;
    const JUMP_TABLE: u16 = 0x007F;

    let n = bytes.len();
    let start = amp + 1;
    if start >= n {
        return None;
    }
    if bytes[start] == b'#' {
        let mut i = start + 1;
        if i >= n {
            return None;
        }
        if bytes[i] == b'x' || bytes[i] == b'X' {
            i += 1;
            let digits_start = i;
            let mut val: u32 = 0;
            while i < n {
                let d = match bytes[i] {
                    b'0'..=b'9' => (bytes[i] - b'0') as u32,
                    b'a'..=b'f' => (bytes[i] - b'a' + 10) as u32,
                    b'A'..=b'F' => (bytes[i] - b'A' + 10) as u32,
                    _ => break,
                };
                if val <= 0x10FFFF {
                    val = (val << 4) | d;
                }
                i += 1;
            }
            if i > digits_start && i < n && bytes[i] == b';' {
                out.push(replace_html_codepoint(val));
                return Some(i + 1);
            }
            return None;
        }
        let digits_start = i;
        let mut val: u32 = 0;
        while i < n && bytes[i].is_ascii_digit() {
            let d = (bytes[i] - b'0') as u32;
            if val <= 0x10FFFF {
                val = val.saturating_mul(10).saturating_add(d);
            }
            i += 1;
        }
        if i > digits_start && i < n && bytes[i] == b';' {
            out.push(replace_html_codepoint(val));
            return Some(i + 1);
        }
        return None;
    }

    let mut tree_idx: usize = 0;
    let mut offset = start;
    while offset < n {
        let mut current = tree_u16(tree_idx);
        let mut value_len = (current & VALUE_LENGTH) >> 14;
        if value_len == 0 && (current & FLAG13) != 0 {
            let run_len = ((current & BRANCH_LENGTH) >> 7) as usize;
            let first_char = (current & JUMP_TABLE) as u8;
            if bytes[offset] != first_char {
                return None;
            }
            offset += 1;
            for r in 1..run_len {
                if offset >= n {
                    return None;
                }
                let idx_in_packed = r - 1;
                let packed = tree_u16(tree_idx + 1 + (idx_in_packed >> 1));
                let expected = if (idx_in_packed & 1) == 0 {
                    (packed & 0xff) as u8
                } else {
                    ((packed >> 8) & 0xff) as u8
                };
                if bytes[offset] != expected {
                    return None;
                }
                offset += 1;
            }
            tree_idx += 1 + (run_len >> 1);
            current = tree_u16(tree_idx);
            value_len = (current & VALUE_LENGTH) >> 14;
            if offset >= n {
                return None;
            }
        }

        let ch = bytes[offset];
        if ch == b';' && value_len != 0 && (current & FLAG13) != 0 {
            emit_tree_value(tree_idx, value_len, out);
            return Some(offset + 1);
        }
        let next = determine_branch(current, tree_idx + (value_len.max(1) as usize), ch);
        if next < 0 {
            return None;
        }
        tree_idx = next as usize;
        let next_cur = tree_u16(tree_idx);
        let next_vlen = (next_cur & VALUE_LENGTH) >> 14;
        if next_vlen != 0 && ch == b';' {
            emit_tree_value(tree_idx, next_vlen, out);
            return Some(offset + 1);
        }
        offset += 1;
    }
    None
}

/// Exact `entities.decodeHTMLStrict` matching `@tryghost/kg-default-nodes`.
pub fn decode_html_strict(s: &str) -> Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first_amp) = memchr_byte(bytes, b'&') else {
        return Cow::Borrowed(s);
    };
    let mut out = String::with_capacity(s.len());
    out.push_str(&s[..first_amp]);
    let mut i = first_amp;
    let n = bytes.len();
    while i < n {
        if bytes[i] == b'&' {
            if let Some(end) = try_decode_entity_strict(bytes, i, &mut out) {
                i = end;
                continue;
            }
            out.push('&');
            i += 1;
        } else if let Some(rel) = memchr_byte(&bytes[i..], b'&') {
            out.push_str(&s[i..i + rel]);
            i += rel;
        } else {
            out.push_str(&s[i..]);
            break;
        }
    }
    Cow::Owned(out)
}

/// Exact `@tryghost/kg-utils` v4+ `slugify` (full UTF-8 + Unicode lowercase).
pub fn kg_slugify(input: &str, tmp: &mut String, out: &mut String) {
    let trimmed = input.trim();
    out.clear();
    if trimmed.is_empty() {
        return;
    }
    tmp.clear();
    let mut prev_ws = false;
    if trimmed.is_ascii() {
        for &b in trimmed.as_bytes() {
            let lb = b.to_ascii_lowercase();
            if matches!(
                lb,
                b'[' | b']'
                    | b'!'
                    | b'"'
                    | b'#'
                    | b'$'
                    | b'%'
                    | b'&'
                    | b'\''
                    | b'('
                    | b')'
                    | b'*'
                    | b'+'
                    | b','
                    | b'.'
                    | b'/'
                    | b':'
                    | b';'
                    | b'<'
                    | b'='
                    | b'>'
                    | b'?'
                    | b'@'
                    | b'\\'
                    | b'^'
                    | b'_'
                    | b'{'
                    | b'|'
                    | b'}'
                    | b'~'
            ) {
                continue;
            }
            if lb.is_ascii_whitespace() {
                if !prev_ws {
                    tmp.push('-');
                    prev_ws = true;
                }
            } else {
                tmp.push(lb as char);
                prev_ws = false;
            }
        }
    } else {
        for c in trimmed.chars() {
            for lc in c.to_lowercase() {
                if lc.is_ascii() {
                    let lb = lc as u8;
                    if matches!(
                        lb,
                        b'[' | b']'
                            | b'!'
                            | b'"'
                            | b'#'
                            | b'$'
                            | b'%'
                            | b'&'
                            | b'\''
                            | b'('
                            | b')'
                            | b'*'
                            | b'+'
                            | b','
                            | b'.'
                            | b'/'
                            | b':'
                            | b';'
                            | b'<'
                            | b'='
                            | b'>'
                            | b'?'
                            | b'@'
                            | b'\\'
                            | b'^'
                            | b'_'
                            | b'{'
                            | b'|'
                            | b'}'
                            | b'~'
                    ) {
                        continue;
                    }
                }
                if lc.is_whitespace() {
                    if !prev_ws {
                        tmp.push('-');
                        prev_ws = true;
                    }
                } else {
                    tmp.push(lc);
                    prev_ws = false;
                }
            }
        }
    }

    // Exact match to JS `.replace(/^-|-{2,}|-$/g, '')` followed by `encodeURIComponent`.
    let bytes = tmp.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        if bytes[i] == b'-' {
            if i == 0 {
                i += 1;
            } else if i + 1 < n && bytes[i + 1] == b'-' {
                while i < n && bytes[i] == b'-' {
                    i += 1;
                }
            } else if i + 1 == n {
                i += 1;
            } else {
                out.push('-');
                i += 1;
            }
        } else {
            let start = i;
            if let Some(rel) = simd::find_byte(&bytes[i + 1..], b'-') {
                i = i + 1 + rel;
            } else {
                i = n;
            }
            encode_uri_component(&tmp[start..i], out);
        }
    }
}

/// Exact `@tryghost/kg-default-nodes/utils/slugify.js` for Header v1/v2 IDs.
pub fn node_slugify(input: &str, out: &mut String) {
    out.clear();
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut prev_ws = false;
    while i < n {
        if bytes[i] == b'<' {
            // /<[^>]*>?/gm
            if let Some(rel) = memchr_byte(&bytes[i + 1..], b'>') {
                i = i + 1 + rel + 1;
            } else {
                break;
            }
            continue;
        }
        let ch = input[i..].chars().next().unwrap();
        i += ch.len_utf8();
        if ch.is_ascii_alphanumeric() || ch == '_' {
            if prev_ws {
                out.push('-');
                prev_ws = false;
            }
            out.push(ch.to_ascii_lowercase());
        } else if ch.is_whitespace() {
            prev_ws = true;
        }
    }
    if prev_ws {
        out.push('-');
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Spooky Extensions: Directive Scanner & Search Document Extractor

#[inline]
fn utf16_len_slice(s: &str) -> usize {
    let bytes = s.as_bytes();
    if bytes.is_ascii() {
        return bytes.len();
    }
    s.chars().map(|c| c.len_utf16()).sum()
}

#[inline]
fn utf16_at(html: &str, cursor_byte: &mut usize, cursor_u16: &mut usize, target_byte: usize) -> usize {
    debug_assert!(target_byte >= *cursor_byte);
    if target_byte > *cursor_byte {
        *cursor_u16 += utf16_len_slice(&html[*cursor_byte..target_byte]);
        *cursor_byte = target_byte;
    }
    *cursor_u16
}

#[inline]
fn is_directive_name_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':')
}

#[inline]
fn is_element_suffix_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
}

#[inline]
fn is_attr_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.')
}

/// Finds the closing `>` of an HTML tag starting after `<tag`, respecting quoted attribute values.
fn find_tag_close_gt(bytes: &[u8], from: usize) -> Option<usize> {
    let mut i = from;
    let n = bytes.len();
    let mut quote: u8 = 0;
    while i < n {
        let b = bytes[i];
        if quote != 0 {
            if b == quote {
                quote = 0;
            }
        } else if b == b'"' || b == b'\'' {
            quote = b;
        } else if b == b'>' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Finds `</tag_lower>` (allowing optional ASCII whitespace before `>`), case-insensitive.
fn find_closing_tag_ws(bytes: &[u8], from: usize, tag_lower: &[u8]) -> Option<(usize, usize)> {
    let mut i = from;
    let n = bytes.len();
    let tlen = tag_lower.len();
    while i + tlen + 3 <= n {
        let rel = memchr_byte(&bytes[i..], b'<')?;
        i += rel;
        if i + tlen + 3 <= n
            && bytes[i + 1] == b'/'
            && eq_ignore_ascii_case(&bytes[i + 2..i + 2 + tlen], tag_lower)
        {
            let mut k = i + 2 + tlen;
            while k < n && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < n && bytes[k] == b'>' {
                return Some((i, k + 1));
            }
        }
        i += 1;
    }
    None
}

#[inline]
fn match_raw_skip_tag(bytes: &[u8], pos: usize) -> Option<&'static [u8]> {
    if pos + 2 >= bytes.len() {
        return None;
    }
    match bytes[pos + 1] | 0x20 {
        b'p' if match_open_tag_name(bytes, pos, b"pre").is_some() => Some(b"pre"),
        b'c' if match_open_tag_name(bytes, pos, b"code").is_some() => Some(b"code"),
        b's' => {
            if match_open_tag_name(bytes, pos, b"script").is_some() {
                Some(b"script")
            } else if match_open_tag_name(bytes, pos, b"style").is_some() {
                Some(b"style")
            } else {
                None
            }
        }
        b't' if match_open_tag_name(bytes, pos, b"textarea").is_some() => Some(b"textarea"),
        _ => None,
    }
}

/// Parses `key="val" key2='val2' key3=bare flag` attributes without regex.
fn parse_directive_attrs(s: &str) -> Vec<(String, String)> {
    let bytes = s.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut attrs: Vec<(String, String)> = Vec::new();

    while i < n {
        while i < n && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= n {
            break;
        }
        let key_start = i;
        while i < n && is_attr_key_byte(bytes[i]) {
            i += 1;
        }
        if i == key_start {
            // Skip unexpected character to guarantee progress
            i += 1;
            continue;
        }
        let key = s[key_start..i].to_string();
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < n && bytes[i] == b'=' {
            i += 1;
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i >= n {
                attrs.push((key, String::new()));
                break;
            }
            let raw_val = if bytes[i] == b'"' || bytes[i] == b'\'' {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                while i < n && bytes[i] != q {
                    i += 1;
                }
                let slice = &s[val_start..i];
                if i < n && bytes[i] == q {
                    i += 1;
                }
                slice
            } else {
                let val_start = i;
                while i < n && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                &s[val_start..i]
            };
            let decoded = if raw_val.contains('&') {
                decode_html_entities(raw_val)
            } else {
                raw_val.to_string()
            };
            attrs.push((key, decoded));
        } else {
            attrs.push((key, "true".to_string()));
        }
    }

    attrs
}

/// Searches forward from `from` for a matching `<!-- /spooky:<name> -->` closing comment,
/// skipping raw-text elements and tracking nested opens of the same directive name.
fn find_closing_comment_directive(html: &str, from: usize, name: &str) -> Option<(usize, usize)> {
    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut i = from;
    let mut depth = 1usize;

    while i < n {
        let Some(rel) = memchr_byte(&bytes[i..], b'<') else {
            return None;
        };
        i += rel;
        if i + 4 <= n && &bytes[i..i + 4] == b"<!--" {
            let Some(end) = find_comment_end(bytes, i + 4) else {
                return None;
            };
            let inner = html[i + 4..end - 3].trim();
            let ib = inner.as_bytes();
            if ib.len() > 8 && eq_ignore_ascii_case(&ib[..8], b"/spooky:") {
                let close_name = inner[8..].trim();
                if close_name.eq_ignore_ascii_case(name) {
                    depth -= 1;
                    if depth == 0 {
                        return Some((i, end));
                    }
                }
            } else if ib.len() > 7 && eq_ignore_ascii_case(&ib[..7], b"spooky:") {
                let rest = &inner[7..];
                let mut k = 0;
                let rb = rest.as_bytes();
                while k < rb.len() && is_directive_name_byte(rb[k]) {
                    k += 1;
                }
                if k > 0 && rest[..k].eq_ignore_ascii_case(name) {
                    depth += 1;
                }
            }
            i = end;
            continue;
        }
        if let Some(skip_tag) = match_raw_skip_tag(bytes, i) {
            if let Some(gt) = find_tag_close_gt(bytes, i + 1 + skip_tag.len()) {
                if let Some((_, close_end)) = find_closing_tag_ws(bytes, gt + 1, skip_tag) {
                    i = close_end;
                    continue;
                }
                return None;
            }
        }
        i += 1;
    }
    None
}

/// Searches forward from `from` for matching `</spooky-<name>>` closing tag,
/// skipping raw-text elements and tracking nested `<spooky-<name>` opens.
fn find_closing_spooky_element(bytes: &[u8], from: usize, full_tag_lower: &[u8]) -> Option<(usize, usize)> {
    let n = bytes.len();
    let tlen = full_tag_lower.len();
    let mut i = from;
    let mut depth = 1usize;

    while i < n {
        let Some(rel) = memchr_byte(&bytes[i..], b'<') else {
            return None;
        };
        i += rel;
        if i + 4 <= n && &bytes[i..i + 4] == b"<!--" {
            if let Some(end) = find_comment_end(bytes, i + 4) {
                i = end;
                continue;
            }
            return None;
        }
        if let Some(skip_tag) = match_raw_skip_tag(bytes, i) {
            if let Some(gt) = find_tag_close_gt(bytes, i + 1 + skip_tag.len()) {
                if let Some((_, close_end)) = find_closing_tag_ws(bytes, gt + 1, skip_tag) {
                    i = close_end;
                    continue;
                }
                return None;
            }
        }
        // Check closing </spooky-<name>>
        if i + tlen + 3 <= n
            && bytes[i + 1] == b'/'
            && eq_ignore_ascii_case(&bytes[i + 2..i + 2 + tlen], full_tag_lower)
        {
            let mut k = i + 2 + tlen;
            while k < n && bytes[k].is_ascii_whitespace() {
                k += 1;
            }
            if k < n && bytes[k] == b'>' {
                depth -= 1;
                if depth == 0 {
                    return Some((i, k + 1));
                }
                i = k + 1;
                continue;
            }
        }
        // Check nested open <spooky-<name> ...>
        if i + 1 + tlen < n
            && eq_ignore_ascii_case(&bytes[i + 1..i + 1 + tlen], full_tag_lower)
            && !is_element_suffix_byte(bytes[i + 1 + tlen])
        {
            if let Some(gt) = find_tag_close_gt(bytes, i + 1 + tlen) {
                let mut before_gt = gt;
                while before_gt > i + 1 + tlen && bytes[before_gt - 1].is_ascii_whitespace() {
                    before_gt -= 1;
                }
                let is_self_closing = before_gt > i + 1 + tlen && bytes[before_gt - 1] == b'/';
                if !is_self_closing {
                    depth += 1;
                }
                i = gt + 1;
                continue;
            }
        }
        i += 1;
    }
    None
}

struct DirectiveHit {
    start: usize,
    end: usize,
    name: String,
    syntax: &'static str,
    attrs: Vec<(String, String)>,
    body_start: Option<usize>,
    body_end: Option<usize>,
}

/// Single-pass SIMD precheck: checks whether `bytes` contains `spooky:` or `<spooky-` (case-insensitive).
#[inline]
fn has_spooky_directive_candidate(bytes: &[u8]) -> bool {
    let n = bytes.len();
    if n < 7 {
        return false;
    }
    // Search for `:` or `-`? Better: `k`/`K` is much rarer than `s`/`S` in English/HTML!
    // Every `spooky:` and `<spooky-` contains `k`/`K` at offset +4!
    let mut i = 4usize;
    while i + 2 < n {
        let Some(rel) = simd::find_byte2(&bytes[i..n - 2], b'k', b'K') else {
            return false;
        };
        let k = i + rel;
        if (bytes[k + 1] | 0x20) == b'y' {
            let after = bytes[k + 2];
            if (after == b':' || (after == b'-' && k >= 5 && bytes[k - 5] == b'<'))
                && eq_ignore_ascii_case(&bytes[k - 4..k], b"spoo")
            {
                return true;
            }
        }
        i = k + 1;
    }
    false
}

/// Single-pass O(N) directive scanner for both HTML comment directives (`<!-- spooky:... -->`)
/// and custom-element aliases (`<spooky-...>`), skipping raw-text tags and emitting UTF-16 offsets.
pub fn scan_spooky_directives(html: &str) -> String {
    let bytes = html.as_bytes();
    if !has_spooky_directive_candidate(bytes) {
        return "[]".to_string();
    }

    let n = bytes.len();
    let mut hits: Vec<DirectiveHit> = Vec::new();
    let mut i = 0usize;
    let mut u16_byte = 0usize;
    let mut u16_pos = 0usize;

    while i < n {
        let Some(rel) = memchr_byte(&bytes[i..], b'<') else {
            break;
        };
        i += rel;

        // 1. HTML comment: <!-- ... -->
        if i + 4 <= n && &bytes[i..i + 4] == b"<!--" {
            let Some(comment_end) = find_comment_end(bytes, i + 4) else {
                break;
            };
            let inner = html[i + 4..comment_end - 3].trim();
            let ib = inner.as_bytes();
            if ib.len() > 7 && eq_ignore_ascii_case(&ib[..7], b"spooky:") {
                let rest = &inner[7..];
                let rb = rest.as_bytes();
                let mut k = 0usize;
                while k < rb.len() && is_directive_name_byte(rb[k]) {
                    k += 1;
                }
                if k > 0 && (k == rb.len() || rb[k].is_ascii_whitespace()) {
                    let name = rest[..k].to_string();
                    let attrs = parse_directive_attrs(&rest[k..]);
                    let start_u16 = utf16_at(html, &mut u16_byte, &mut u16_pos, i);
                    if let Some((close_start, close_end)) =
                        find_closing_comment_directive(html, comment_end, &name)
                    {
                        let body_start_u16 =
                            utf16_at(html, &mut u16_byte, &mut u16_pos, comment_end);
                        let body_end_u16 =
                            utf16_at(html, &mut u16_byte, &mut u16_pos, close_start);
                        let end_u16 = utf16_at(html, &mut u16_byte, &mut u16_pos, close_end);
                        hits.push(DirectiveHit {
                            start: start_u16,
                            end: end_u16,
                            name,
                            syntax: "comment",
                            attrs,
                            body_start: Some(body_start_u16),
                            body_end: Some(body_end_u16),
                        });
                        i = close_end;
                        continue;
                    } else {
                        let end_u16 = utf16_at(html, &mut u16_byte, &mut u16_pos, comment_end);
                        hits.push(DirectiveHit {
                            start: start_u16,
                            end: end_u16,
                            name,
                            syntax: "comment",
                            attrs,
                            body_start: None,
                            body_end: None,
                        });
                        i = comment_end;
                        continue;
                    }
                }
            }
            i = comment_end;
            continue;
        }

        // 2. Skip raw-text / code elements (<pre>, <code>, <script>, <style>, <textarea>)
        if let Some(skip_tag) = match_raw_skip_tag(bytes, i) {
            if let Some(gt) = find_tag_close_gt(bytes, i + 1 + skip_tag.len()) {
                let mut before_gt = gt;
                while before_gt > i + 1 + skip_tag.len() && bytes[before_gt - 1].is_ascii_whitespace() {
                    before_gt -= 1;
                }
                if before_gt > i + 1 + skip_tag.len() && bytes[before_gt - 1] == b'/' {
                    i = gt + 1;
                    continue;
                }
                if let Some((_, close_end)) = find_closing_tag_ws(bytes, gt + 1, skip_tag) {
                    i = close_end;
                    continue;
                }
                break;
            }
        }

        // 3. Custom-element alias: <spooky-<name> ...>
        if i + 8 < n && eq_ignore_ascii_case(&bytes[i..i + 8], b"<spooky-") {
            let name_start = i + 8;
            let mut name_end = name_start;
            while name_end < n && is_element_suffix_byte(bytes[name_end]) {
                name_end += 1;
            }
            if name_end > name_start
                && name_end < n
                && (bytes[name_end].is_ascii_whitespace()
                    || bytes[name_end] == b'/'
                    || bytes[name_end] == b'>')
            {
                if let Some(gt) = find_tag_close_gt(bytes, name_end) {
                    let open_end = gt + 1;
                    let name_lower = html[name_start..name_end].to_ascii_lowercase();
                    let mut before_gt = gt;
                    while before_gt > name_end && bytes[before_gt - 1].is_ascii_whitespace() {
                        before_gt -= 1;
                    }
                    let is_self_closing = before_gt > name_end && bytes[before_gt - 1] == b'/';
                    let attrs_end = if is_self_closing {
                        before_gt - 1
                    } else {
                        before_gt
                    };
                    let attrs = parse_directive_attrs(&html[name_end..attrs_end]);
                    let start_u16 = utf16_at(html, &mut u16_byte, &mut u16_pos, i);

                    if is_self_closing {
                        let end_u16 = utf16_at(html, &mut u16_byte, &mut u16_pos, open_end);
                        hits.push(DirectiveHit {
                            start: start_u16,
                            end: end_u16,
                            name: name_lower,
                            syntax: "element",
                            attrs,
                            body_start: None,
                            body_end: None,
                        });
                        i = open_end;
                        continue;
                    }

                    let mut full_tag = Vec::with_capacity(7 + name_lower.len());
                    full_tag.extend_from_slice(b"spooky-");
                    full_tag.extend_from_slice(name_lower.as_bytes());

                    if let Some((close_start, close_end)) =
                        find_closing_spooky_element(bytes, open_end, &full_tag)
                    {
                        let has_body = !html[open_end..close_start].trim().is_empty();
                        let (body_start, body_end) = if has_body {
                            let bs = utf16_at(html, &mut u16_byte, &mut u16_pos, open_end);
                            let be = utf16_at(html, &mut u16_byte, &mut u16_pos, close_start);
                            (Some(bs), Some(be))
                        } else {
                            (None, None)
                        };
                        let end_u16 = utf16_at(html, &mut u16_byte, &mut u16_pos, close_end);
                        hits.push(DirectiveHit {
                            start: start_u16,
                            end: end_u16,
                            name: name_lower,
                            syntax: "element",
                            attrs,
                            body_start,
                            body_end,
                        });
                        i = close_end;
                        continue;
                    } else {
                        let end_u16 = utf16_at(html, &mut u16_byte, &mut u16_pos, open_end);
                        hits.push(DirectiveHit {
                            start: start_u16,
                            end: end_u16,
                            name: name_lower,
                            syntax: "element",
                            attrs,
                            body_start: None,
                            body_end: None,
                        });
                        i = open_end;
                        continue;
                    }
                }
            }
        }

        i += 1;
    }

    if hits.is_empty() {
        return "[]".to_string();
    }

    let mut out = String::with_capacity(hits.len() * 96);
    out.push('[');
    for (idx, hit) in hits.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("{\"start\":");
        spooky_json::push_usize(&mut out, hit.start);
        out.push_str(",\"end\":");
        spooky_json::push_usize(&mut out, hit.end);
        out.push_str(",\"name\":");
        spooky_json::push_json_str(&mut out, &hit.name);
        out.push_str(",\"syntax\":");
        spooky_json::push_json_str(&mut out, hit.syntax);
        out.push_str(",\"attrs\":{");
        for (aidx, (k, v)) in hit.attrs.iter().enumerate() {
            if aidx > 0 {
                out.push(',');
            }
            spooky_json::push_json_str(&mut out, k);
            out.push(':');
            spooky_json::push_json_str(&mut out, v);
        }
        out.push('}');
        if let (Some(bs), Some(be)) = (hit.body_start, hit.body_end) {
            out.push_str(",\"bodyStart\":");
            spooky_json::push_usize(&mut out, bs);
            out.push_str(",\"bodyEnd\":");
            spooky_json::push_usize(&mut out, be);
        }
        out.push('}');
    }
    out.push(']');
    out
}

#[inline]
fn is_void_tag_ci(name: &[u8]) -> bool {
    if name.is_empty() || name.len() > 6 {
        return false;
    }
    let mut lower = [0u8; 6];
    for (i, &b) in name.iter().enumerate() {
        lower[i] = b.to_ascii_lowercase();
    }
    matches!(
        &lower[..name.len()],
        b"area"
            | b"base"
            | b"br"
            | b"col"
            | b"embed"
            | b"hr"
            | b"img"
            | b"input"
            | b"link"
            | b"meta"
            | b"param"
            | b"source"
            | b"track"
            | b"wbr"
    )
}

#[inline]
fn contains_bookmark_noise_class(tag_inner: &[u8]) -> bool {
    if tag_inner.len() < 16 {
        return false;
    }
    tag_inner.windows(20).any(|w| w.eq_ignore_ascii_case(b"kg-bookmark-metadata"))
        || tag_inner.windows(16).any(|w| w.eq_ignore_ascii_case(b"kg-bookmark-icon"))
        || tag_inner.windows(21).any(|w| w.eq_ignore_ascii_case(b"kg-bookmark-thumbnail"))
}

/// Single-pass HTML tokenizer for search indexing: extracts clean plaintext (stripping
/// Single-pass SIMD precheck for `kg-bookmark-` (case-insensitive) in HTML.
#[inline]
fn has_bookmark_noise_candidate(bytes: &[u8]) -> bool {
    let n = bytes.len();
    if n < 12 {
        return false;
    }
    let mut i = 0usize;
    while i + 12 <= n {
        let Some(rel) = simd::find_byte2(&bytes[i..n - 11], b'k', b'K') else {
            return false;
        };
        let p = i + rel;
        if (bytes[p + 1] | 0x20) == b'g'
            && bytes[p + 2] == b'-'
            && eq_ignore_ascii_case(&bytes[p + 3..p + 12], b"bookmark-")
        {
            return true;
        }
        i = p + 1;
    }
    false
}

/// `<script>`, `<style>`, `<noscript>`, `<svg>`, and Ghost bookmark metadata noise) and
/// simultaneously collects deduplicated `<h1>`..`<h4>` headings (capped at 64).
pub fn extract_search_document(html: &str) -> String {
    let bytes = html.as_bytes();
    let n = bytes.len();
    let has_bookmark = has_bookmark_noise_candidate(bytes);
    let mut w = PlaintextWriter::new((n / 2).max(64));
    let mut headings: Vec<String> = Vec::new();
    let mut heading_writer = PlaintextWriter::new(128);
    let mut heading_level: u8 = 0;
    let mut skip_noise_depth: usize = 0;
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'<' {
            if i + 4 <= n && &bytes[i..i + 4] == b"<!--" {
                if let Some(end) = find_comment_end(bytes, i + 4) {
                    i = end;
                    continue;
                }
            }
            if i + 1 < n && matches!(bytes[i + 1], b's' | b'S' | b'n' | b'N') {
                let skip_tag: Option<&[u8]> = if match_open_tag_name(bytes, i, b"script").is_some()
                {
                    Some(b"script")
                } else if match_open_tag_name(bytes, i, b"style").is_some() {
                    Some(b"style")
                } else if match_open_tag_name(bytes, i, b"noscript").is_some() {
                    Some(b"noscript")
                } else if match_open_tag_name(bytes, i, b"svg").is_some() {
                    Some(b"svg")
                } else {
                    None
                };
                if let Some(tag) = skip_tag {
                    if let Some(rel_gt) = memchr_byte(&bytes[i + 1..], b'>') {
                        let gt = i + 1 + rel_gt;
                        let is_self_closing = gt > i + 1 && bytes[gt - 1] == b'/';
                        if is_self_closing {
                            i = gt + 1;
                            continue;
                        }
                        if let Some((_, end)) = find_closing_tag_ws(bytes, gt + 1, tag) {
                            i = end;
                            continue;
                        }
                        i = n;
                        continue;
                    }
                }
            }

            if let Some(rel) = simd::find_byte2(&bytes[i + 1..], b'>', b'<') {
                let j = i + 1 + rel;
                if bytes[j] == b'>' {
                    let tag_inner = &bytes[i + 1..j];
                    let tag_end = j + 1;
                    let is_close = tag_inner.starts_with(b"/");
                    let name_start = if is_close { 1 } else { 0 };
                    let mut name_end = name_start;
                    while name_end < tag_inner.len()
                        && (tag_inner[name_end].is_ascii_alphanumeric()
                            || tag_inner[name_end] == b'-')
                    {
                        name_end += 1;
                    }
                    let tag_name = &tag_inner[name_start..name_end];
                    let is_self_closing =
                        !is_close && !tag_inner.is_empty() && tag_inner[tag_inner.len() - 1] == b'/';

                    if skip_noise_depth > 0 {
                        if is_close {
                            skip_noise_depth -= 1;
                        } else if !is_self_closing && !is_void_tag_ci(tag_name) {
                            skip_noise_depth += 1;
                        }
                        i = tag_end;
                        continue;
                    }

                    if has_bookmark && !is_close && contains_bookmark_noise_class(tag_inner) {
                        if !is_self_closing && !is_void_tag_ci(tag_name) {
                            skip_noise_depth = 1;
                        }
                        i = tag_end;
                        continue;
                    }

                    if is_close {
                        if heading_level != 0
                            && tag_name.len() == 2
                            && (tag_name[0] | 0x20) == b'h'
                            && tag_name[1] == heading_level
                        {
                            let raw_h = heading_writer.out.trim();
                            if !raw_h.is_empty() && headings.len() < 64 {
                                let clean = if !raw_h.contains('\n') && !raw_h.contains("  ") && !raw_h.contains('\t') {
                                    Cow::Borrowed(raw_h)
                                } else {
                                    let mut collapsed = String::with_capacity(raw_h.len());
                                    for (idx, part) in raw_h.split_whitespace().enumerate() {
                                        if idx > 0 {
                                            collapsed.push(' ');
                                        }
                                        collapsed.push_str(part);
                                    }
                                    Cow::Owned(collapsed)
                                };
                                if !clean.is_empty() && !headings.iter().any(|h| h.as_str() == clean.as_ref()) {
                                    headings.push(clean.into_owned());
                                }
                            }
                            heading_writer.clear();
                            heading_level = 0;
                        }
                        if is_block_close_tag(tag_name) {
                            w.push_double_newline();
                        }
                    } else if heading_level == 0
                        && tag_name.len() == 2
                        && (tag_name[0] | 0x20) == b'h'
                        && matches!(tag_name[1], b'1'..=b'4')
                    {
                        heading_writer.clear();
                        heading_level = tag_name[1];
                    } else if tag_name.len() == 2
                        && (tag_name[0] | 0x20) == b'b'
                        && (tag_name[1] | 0x20) == b'r'
                        && is_br_tail(&tag_inner[2..])
                    {
                        w.push_double_newline();
                        if heading_level != 0 {
                            heading_writer.push_char(' ');
                        }
                    }
                    i = tag_end;
                    continue;
                }
            }
            if skip_noise_depth == 0 {
                w.push_char('<');
                if heading_level != 0 {
                    heading_writer.push_char('<');
                }
            }
            i += 1;
        } else if skip_noise_depth > 0 {
            let next_lt = memchr_byte(&bytes[i + 1..], b'<')
                .map(|r| i + 1 + r)
                .unwrap_or(n);
            i = next_lt;
        } else if b == b'&' {
            if let Some((end, decoded)) = try_parse_entity(html, i) {
                match decoded {
                    DecodedEntity::Empty => {}
                    DecodedEntity::Char(c) => {
                        w.push_char(c);
                        if heading_level != 0 {
                            heading_writer.push_char(c);
                        }
                    }
                    DecodedEntity::Str(s) => {
                        w.push_str(s);
                        if heading_level != 0 {
                            heading_writer.push_str(s);
                        }
                    }
                }
                i = end;
            } else {
                w.push_char('&');
                if heading_level != 0 {
                    heading_writer.push_char('&');
                }
                i += 1;
            }
        } else if heading_level == 0 && w.started {
            if b == b' ' || b == b'\t' {
                if w.pending_newlines == 0 {
                    w.pending_space = true;
                }
                i += 1;
                while i < n && (bytes[i] == b' ' || bytes[i] == b'\t') {
                    i += 1;
                }
            } else if b == b'\n' {
                w.push_newline();
                i += 1;
                while i < n && bytes[i] == b'\n' {
                    w.push_newline();
                    i += 1;
                }
            } else {
                let run_end = simd::advance_plaintext_verbatim(bytes, i);
                w.flush_pending();
                w.out.push_str(&html[i..run_end]);
                i = run_end;
            }
        } else {
            let end = simd::find_byte2(&bytes[i + 1..], b'<', b'&')
                .map(|r| i + 1 + r)
                .unwrap_or(n);
            let slice = &html[i..end];
            w.push_str(slice);
            if heading_level != 0 {
                heading_writer.push_str(slice);
            }
            i = end;
        }
    }

    let plaintext = w.finish();
    let mut out = String::with_capacity(plaintext.len() + headings.len() * 32 + 32);
    out.push_str("{\"plaintext\":");
    spooky_json::push_json_str(&mut out, &plaintext);
    out.push_str(",\"headings\":[");
    for (idx, h) in headings.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        spooky_json::push_json_str(&mut out, h);
    }
    out.push_str("]}");
    out
}

// ---------------------------------------------------------------------------
// Single-pass SIMD128-accelerated Sandbox HTML Sanitizer
// ---------------------------------------------------------------------------

#[inline]
fn is_sandbox_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c')
}

#[inline]
fn is_sandbox_tag_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'-' || b == b':'
}

#[inline]
fn is_sandbox_attr_name_valid(lower: &[u8]) -> bool {
    !lower.is_empty()
        && lower[0].is_ascii_lowercase()
        && lower
            .iter()
            .all(|&b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b':' | b'_' | b'-'))
}

#[inline]
fn is_drop_with_content_tag(lower: &[u8]) -> bool {
    match lower.len() {
        3 => lower == b"svg",
        4 => lower == b"math",
        5 => lower == b"style" || lower == b"embed",
        6 => matches!(
            lower,
            b"script" | b"iframe" | b"object" | b"select" | b"button" | b"applet"
        ),
        8 => lower == b"textarea" || lower == b"template" || lower == b"noscript",
        _ => false,
    }
}

#[inline]
fn is_drop_tag_only(lower: &[u8]) -> bool {
    match lower.len() {
        4 => matches!(lower, b"form" | b"meta" | b"link" | b"base"),
        5 => lower == b"input",
        _ => false,
    }
}

#[inline]
fn is_url_attr(lower: &[u8]) -> bool {
    match lower.len() {
        3 => lower == b"src",
        4 => lower == b"href" || lower == b"data" || lower == b"cite",
        6 => matches!(lower, b"action" | b"poster" | b"usemap" | b"dynsrc" | b"lowsrc"),
        8 => lower == b"longdesc",
        10 => lower == b"background" || lower == b"xlink:href",
        _ => false,
    }
}

#[inline]
fn is_forbidden_attr(lower: &[u8]) -> bool {
    (lower.len() >= 2 && lower[0] == b'o' && lower[1] == b'n')
        || match lower.len() {
            6 => lower == b"srcdoc",
            9 => lower == b"autofocus",
            10 => lower == b"formaction",
            _ => false,
        }
}

fn is_kg_card_comment(comment: &[u8]) -> bool {
    if comment.len() < 7 || !comment.starts_with(b"<!--") || !comment.ends_with(b"-->") {
        return false;
    }
    let mut inner = &comment[4..comment.len() - 3];
    while !inner.is_empty() && is_sandbox_ws(inner[0]) {
        inner = &inner[1..];
    }
    while !inner.is_empty() && is_sandbox_ws(inner[inner.len() - 1]) {
        inner = &inner[..inner.len() - 1];
    }
    let rest = if inner.len() >= 14 && eq_ignore_ascii_case(&inner[..14], b"kg-card-begin:") {
        &inner[14..]
    } else if inner.len() >= 12 && eq_ignore_ascii_case(&inner[..12], b"kg-card-end:") {
        &inner[12..]
    } else {
        return false;
    };
    !rest.is_empty()
        && rest
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Decodes HTML entities (including semicolon-less numeric/named forms browsers accept)
/// for URL scheme and CSS style security validation.
fn decode_sandbox_entities<'a>(raw: &'a str) -> Cow<'a, str> {
    let bytes = raw.as_bytes();
    let Some(first_amp) = memchr_byte(bytes, b'&') else {
        return Cow::Borrowed(raw);
    };
    let mut out = String::with_capacity(raw.len());
    out.push_str(&raw[..first_amp]);
    let n = bytes.len();
    let mut i = first_amp;

    while i < n {
        if bytes[i] != b'&' {
            let start = i;
            if let Some(rel) = memchr_byte(&bytes[i..], b'&') {
                i += rel;
                out.push_str(&raw[start..i]);
            } else {
                out.push_str(&raw[start..]);
                break;
            }
            continue;
        }

        let mut j = i + 1;
        if j < n && bytes[j] == b'#' {
            j += 1;
            if j < n && (bytes[j] == b'x' || bytes[j] == b'X') {
                j += 1;
                let dstart = j;
                let mut cp: u32 = 0;
                let mut overflow = false;
                while j < n {
                    let d = match bytes[j] {
                        b'0'..=b'9' => (bytes[j] - b'0') as u32,
                        b'a'..=b'f' => (bytes[j] - b'a' + 10) as u32,
                        b'A'..=b'F' => (bytes[j] - b'A' + 10) as u32,
                        _ => break,
                    };
                    if cp > 0x10ffff {
                        overflow = true;
                    } else {
                        cp = (cp << 4) | d;
                    }
                    j += 1;
                }
                if j > dstart {
                    if j < n && bytes[j] == b';' {
                        j += 1;
                    }
                    if !overflow && cp > 0 && cp <= 0x10ffff {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                    i = j;
                    continue;
                }
            } else {
                let dstart = j;
                let mut cp: u32 = 0;
                let mut overflow = false;
                while j < n && bytes[j].is_ascii_digit() {
                    let d = (bytes[j] - b'0') as u32;
                    if cp > 0x10ffff {
                        overflow = true;
                    } else {
                        cp = cp.saturating_mul(10).saturating_add(d);
                    }
                    j += 1;
                }
                if j > dstart {
                    if j < n && bytes[j] == b';' {
                        j += 1;
                    }
                    if !overflow && cp > 0 && cp <= 0x10ffff {
                        if let Some(ch) = char::from_u32(cp) {
                            out.push(ch);
                        }
                    }
                    i = j;
                    continue;
                }
            }
        } else if j < n && bytes[j].is_ascii_alphabetic() {
            let nstart = j;
            while j < n && bytes[j].is_ascii_alphabetic() {
                j += 1;
            }
            let name = &bytes[nstart..j];
            if j < n && bytes[j] == b';' {
                j += 1;
            }
            if name.len() <= 7 {
                let mut lower = [0u8; 7];
                for (k, &b) in name.iter().enumerate() {
                    lower[k] = b.to_ascii_lowercase();
                }
                let rep = match &lower[..name.len()] {
                    b"colon" => Some(':'),
                    b"tab" => Some('\t'),
                    b"newline" => Some('\n'),
                    b"amp" => Some('&'),
                    b"lt" => Some('<'),
                    b"gt" => Some('>'),
                    b"quot" => Some('"'),
                    b"apos" => Some('\''),
                    _ => None,
                };
                if let Some(ch) = rep {
                    out.push(ch);
                }
            }
            i = j;
            continue;
        }

        out.push('&');
        i += 1;
    }

    Cow::Owned(out)
}

#[inline]
fn is_dangerous_sandbox_url(raw: &str) -> bool {
    // Fast path for the 99% common case: clean https://, http://, /, or # URLs without entities or control chars.
    let rb = raw.as_bytes();
    if !rb.is_empty() {
        let first = rb[0];
        if first == b'/' || first == b'#' {
            return false;
        }
        if rb.len() >= 7
            && (first | 0x20) == b'h'
            && (eq_ignore_ascii_case(&rb[..7], b"http://")
                || (rb.len() >= 8 && eq_ignore_ascii_case(&rb[..8], b"https://")))
        {
            return false;
        }
    }
    is_dangerous_sandbox_url_slow(raw)
}

fn is_dangerous_sandbox_url_slow(raw: &str) -> bool {
    let decoded = decode_sandbox_entities(raw);
    let mut buf = [0u8; 32];
    let mut len = 0usize;
    for ch in decoded.chars() {
        let cp = ch as u32;
        if cp <= 0x20 || (cp >= 0x7f && cp <= 0x9f) {
            continue;
        }
        if cp < 128 {
            buf[len] = (cp as u8).to_ascii_lowercase();
            len += 1;
            if len == buf.len() {
                break;
            }
        } else {
            break;
        }
    }
    let prefix = &buf[..len];
    if prefix.starts_with(b"javascript:")
        || prefix.starts_with(b"vbscript:")
        || prefix.starts_with(b"file:")
    {
        return true;
    }
    if prefix.starts_with(b"data:") {
        let rest = &prefix[5..];
        let safe_raster = rest.starts_with(b"image/png;")
            || rest.starts_with(b"image/png,")
            || rest.starts_with(b"image/jpeg;")
            || rest.starts_with(b"image/jpeg,")
            || rest.starts_with(b"image/gif;")
            || rest.starts_with(b"image/gif,")
            || rest.starts_with(b"image/webp;")
            || rest.starts_with(b"image/webp,");
        return !safe_raster;
    }
    false
}

#[inline]
fn is_dangerous_sandbox_style(raw: &str) -> bool {
    let rb = raw.as_bytes();
    // Fast zero-copy path: if no `&` entity and no `/*` comment, scan `rb` directly case-insensitively!
    if simd::find_byte2(rb, b'&', b'/').is_none() {
        let n = rb.len();
        let skip_ws = |mut p: usize| -> usize {
            while p < n && is_sandbox_ws(rb[p]) {
                p += 1;
            }
            p
        };
        for idx in 0..n {
            match rb[idx] | 0x20 {
                b'u' if idx + 3 <= n && eq_ignore_ascii_case(&rb[idx..idx + 3], b"url") => {
                    let p = skip_ws(idx + 3);
                    if p < n && rb[p] == b'(' {
                        return true;
                    }
                }
                b'e' if idx + 10 <= n && eq_ignore_ascii_case(&rb[idx..idx + 10], b"expression") => {
                    let p = skip_ws(idx + 10);
                    if p < n && rb[p] == b'(' {
                        return true;
                    }
                }
                b'`' => {} // unused; `@` handled below since `'@' | 0x20 == '`'`
                b'm' => {}
                b'b' if idx + 8 <= n && eq_ignore_ascii_case(&rb[idx..idx + 8], b"behavior") => {
                    let p = skip_ws(idx + 8);
                    if p < n && rb[p] == b':' {
                        return true;
                    }
                }
                b'p' if idx + 8 <= n && eq_ignore_ascii_case(&rb[idx..idx + 8], b"position") => {
                    let p = skip_ws(idx + 8);
                    if p < n && rb[p] == b':' {
                        let p2 = skip_ws(p + 1);
                        if p2 + 5 <= n && eq_ignore_ascii_case(&rb[p2..p2 + 5], b"fixed") {
                            return true;
                        }
                    }
                }
                _ => {
                    let b = rb[idx];
                    if b == b'@' && idx + 7 <= n && eq_ignore_ascii_case(&rb[idx..idx + 7], b"@import") {
                        return true;
                    }
                    if b == b'-' && idx + 12 <= n && eq_ignore_ascii_case(&rb[idx..idx + 12], b"-moz-binding") {
                        return true;
                    }
                }
            }
        }
        return false;
    }
    is_dangerous_sandbox_style_slow(raw)
}

fn is_dangerous_sandbox_style_slow(raw: &str) -> bool {
    let decoded = decode_sandbox_entities(raw);
    let bytes = decoded.as_bytes();
    let n = bytes.len();
    // Fast path: stack buffer for styles <= 256 bytes (99.9% of inline style attributes)
    let mut stack_buf = [0u8; 256];
    let mut heap_buf: Vec<u8> = Vec::new();
    let mut len = 0usize;
    let use_heap = n > stack_buf.len();
    if use_heap {
        heap_buf.reserve(n);
    }
    let mut i = 0usize;
    while i < n {
        if i + 1 < n && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < n && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            if i + 1 < n {
                i += 2;
            } else {
                break;
            }
            continue;
        }
        let b = bytes[i].to_ascii_lowercase();
        if use_heap {
            heap_buf.push(b);
        } else {
            stack_buf[len] = b;
            len += 1;
        }
        i += 1;
    }

    let c: &[u8] = if use_heap { &heap_buf } else { &stack_buf[..len] };
    let cn = c.len();
    let skip_ws = |mut p: usize| -> usize {
        while p < cn && is_sandbox_ws(c[p]) {
            p += 1;
        }
        p
    };

    for idx in 0..cn {
        let b = c[idx];
        // Quick first-byte dispatch avoids 5 prefix checks per byte
        match b {
            b'u' if c[idx..].starts_with(b"url") => {
                let p = skip_ws(idx + 3);
                if p < cn && c[p] == b'(' {
                    return true;
                }
            }
            b'e' if c[idx..].starts_with(b"expression") => {
                let p = skip_ws(idx + 10);
                if p < cn && c[p] == b'(' {
                    return true;
                }
            }
            b'@' if c[idx..].starts_with(b"@import") => return true,
            b'-' if c[idx..].starts_with(b"-moz-binding") => return true,
            b'b' if c[idx..].starts_with(b"behavior") => {
                let p = skip_ws(idx + 8);
                if p < cn && c[p] == b':' {
                    return true;
                }
            }
            b'p' if c[idx..].starts_with(b"position") => {
                let p = skip_ws(idx + 8);
                if p < cn && c[p] == b':' {
                    let p2 = skip_ws(p + 1);
                    if c[p2..].starts_with(b"fixed") {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Finds the end `>` of an HTML tag starting at `lt`, respecting single/double quoted attributes.
#[inline]
fn find_sandbox_tag_end(bytes: &[u8], lt: usize) -> Option<usize> {
    let n = bytes.len();
    let mut i = lt + 1;
    let mut quote: u8 = 0;
    while i < n {
        if quote != 0 {
            let rel = memchr_byte(&bytes[i..], quote)?;
            i += rel + 1;
            quote = 0;
        } else {
            let rel = simd::find_byte3(&bytes[i..], b'>', b'"', b'\'')?;
            i += rel;
            let b = bytes[i];
            if b == b'>' {
                return Some(i);
            }
            quote = b;
            i += 1;
        }
    }
    None
}

/// Sanitizes attributes of an opening tag, appending safe canonicalized attributes directly to `out`.
/// Returns `true` if the tag is self-closing (`/>`).
fn write_sanitized_attributes(attr_slice: &str, out: &mut String, name_buf: &mut [u8; 64]) -> bool {
    let bytes = attr_slice.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut self_closing = false;

    while i < n {
        while i < n && is_sandbox_ws(bytes[i]) {
            i += 1;
        }
        if i >= n {
            break;
        }
        if bytes[i] == b'/' {
            let mut k = i + 1;
            while k < n && is_sandbox_ws(bytes[k]) {
                k += 1;
            }
            if k >= n {
                self_closing = true;
                break;
            }
            i += 1;
            continue;
        }

        let name_start = i;
        while i < n
            && !is_sandbox_ws(bytes[i])
            && bytes[i] != b'='
            && bytes[i] != b'/'
            && bytes[i] != b'>'
        {
            i += 1;
        }
        if i == name_start {
            i += 1;
            continue;
        }
        let raw_name = &bytes[name_start..i];

        while i < n && is_sandbox_ws(bytes[i]) {
            i += 1;
        }
        let mut has_value = false;
        let mut value = "";
        if i < n && bytes[i] == b'=' {
            has_value = true;
            i += 1;
            while i < n && is_sandbox_ws(bytes[i]) {
                i += 1;
            }
            if i < n && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let val_start = i;
                if let Some(rel) = memchr_byte(&bytes[i..], q) {
                    value = &attr_slice[val_start..i + rel];
                    i += rel + 1;
                } else {
                    value = &attr_slice[val_start..n];
                    i = n;
                }
            } else {
                let val_start = i;
                while i < n && !is_sandbox_ws(bytes[i]) && bytes[i] != b'>' {
                    i += 1;
                }
                value = &attr_slice[val_start..i];
            }
        }

        // Fast zero-alloc lowercase copy into stack buffer (attributes > 64 bytes fallback to Vec)
        let lower_vec;
        let lower_name: &[u8] = if raw_name.len() <= name_buf.len() {
            for (k, &b) in raw_name.iter().enumerate() {
                name_buf[k] = b.to_ascii_lowercase();
            }
            &name_buf[..raw_name.len()]
        } else {
            lower_vec = raw_name.iter().map(|&b| b.to_ascii_lowercase()).collect::<Vec<u8>>();
            lower_vec.as_slice()
        };

        if is_forbidden_attr(lower_name) || !is_sandbox_attr_name_valid(lower_name) {
            continue;
        }
        if is_url_attr(lower_name) && (!has_value || is_dangerous_sandbox_url(value)) {
            continue;
        }
        if lower_name == b"style" && is_dangerous_sandbox_style(value) {
            continue;
        }

        out.push(' ');
        // `lower_name` is guaranteed ASCII lowercase `[a-z0-9:_-]+` by `is_sandbox_attr_name_valid`.
        out.push_str(std::str::from_utf8(lower_name).unwrap());
        if has_value {
            out.push_str("=\"");
            escape_html_basic(value, out);
            out.push('"');
        }
    }

    self_closing
}

/// Single-pass SIMD128-accelerated byte-state-machine HTML sanitizer for unclaimed sandboxes.
///
/// Strips dangerous elements (`script`, `style`, `iframe`, `object`, `embed`, `applet`, `svg`, `math`,
/// `template`, `noscript`, `textarea`, `select`, `button`, `form`, `input`, `meta`, `link`, `base`),
/// `on*` event handlers, `srcdoc`/`formaction`/`autofocus`, dangerous `style` rules, and unsafe URL
/// schemes (`javascript:`, `vbscript:`, `file:`, `data:` except safe raster `data:image/(png|jpeg|gif|webp)`).
/// Immune to nested-tag smuggling (`<scr<script>ipt>`) in a single deterministic O(N) pass.
pub fn sanitize_sandbox_html(html: &str) -> String {
    if html.is_empty() {
        return String::new();
    }
    let input: Cow<'_, str> = if memchr_byte(html.as_bytes(), 0).is_some() {
        Cow::Owned(html.replace('\0', ""))
    } else {
        Cow::Borrowed(html)
    };
    let s = input.as_ref();
    let bytes = s.as_bytes();
    let n = bytes.len();

    let Some(first_lt) = memchr_byte(bytes, b'<') else {
        return input.into_owned();
    };

    let mut out = String::with_capacity(n);
    out.push_str(&s[..first_lt]);
    let mut i = first_lt;
    let mut drop_tag_buf = [0u8; 16];
    let mut drop_tag_len: usize = 0;
    let mut drop_depth: usize = 0;
    let mut tag_name_buf = [0u8; 64];
    let mut attr_name_buf = [0u8; 64];

    while i < n {
        let lt = if bytes[i] == b'<' {
            i
        } else {
            match memchr_byte(&bytes[i..], b'<') {
                Some(rel) => {
                    let pos = i + rel;
                    if drop_tag_len == 0 {
                        out.push_str(&s[i..pos]);
                    }
                    pos
                }
                None => {
                    if drop_tag_len == 0 {
                        out.push_str(&s[i..]);
                    }
                    break;
                }
            }
        };

        // HTML comments (`<!-- ... -->`)
        if lt + 4 <= n && &bytes[lt..lt + 4] == b"<!--" {
            let Some(end) = find_comment_end(bytes, lt + 4) else {
                break;
            };
            if drop_tag_len == 0 && is_kg_card_comment(&bytes[lt..end]) {
                out.push_str(&s[lt..end]);
            }
            i = end;
            continue;
        }

        // DOCTYPE / XML processing instructions (`<!...>` or `<?...>`)
        if lt + 1 < n && (bytes[lt + 1] == b'!' || bytes[lt + 1] == b'?') {
            let Some(rel) = memchr_byte(&bytes[lt + 2..], b'>') else {
                break;
            };
            i = lt + 2 + rel + 1;
            continue;
        }

        let is_close = lt + 1 < n && bytes[lt + 1] == b'/';
        let name_start = lt + if is_close { 2 } else { 1 };
        let mut name_end = name_start;
        while name_end < n && is_sandbox_tag_char(bytes[name_end]) {
            name_end += 1;
        }

        if name_end == name_start {
            // Bare `<` in text
            if drop_tag_len == 0 {
                out.push_str("&lt;");
            }
            i = lt + 1;
            continue;
        }

        let Some(gt) = find_sandbox_tag_end(bytes, lt) else {
            // Unclosed tag: drop to end for safety
            break;
        };

        let tag_len = name_end - name_start;
        let tag_vec;
        let tag_lower: &[u8] = if tag_len <= tag_name_buf.len() {
            for (k, &b) in bytes[name_start..name_end].iter().enumerate() {
                tag_name_buf[k] = b.to_ascii_lowercase();
            }
            &tag_name_buf[..tag_len]
        } else {
            tag_vec = bytes[name_start..name_end]
                .iter()
                .map(|&b| b.to_ascii_lowercase())
                .collect::<Vec<u8>>();
            tag_vec.as_slice()
        };

        if drop_tag_len > 0 {
            if tag_lower == &drop_tag_buf[..drop_tag_len] {
                if is_close {
                    drop_depth = drop_depth.saturating_sub(1);
                    if drop_depth == 0 {
                        drop_tag_len = 0;
                    }
                } else {
                    let inner = &bytes[name_end..gt];
                    let trimmed = inner
                        .iter()
                        .rposition(|&b| !is_sandbox_ws(b))
                        .map(|p| inner[p])
                        .unwrap_or(0);
                    if trimmed != b'/' {
                        drop_depth += 1;
                    }
                }
            }
            i = gt + 1;
            continue;
        }

        if is_drop_with_content_tag(tag_lower) {
            if !is_close {
                let inner = &bytes[name_end..gt];
                let trimmed = inner
                    .iter()
                    .rposition(|&b| !is_sandbox_ws(b))
                    .map(|p| inner[p])
                    .unwrap_or(0);
                let is_self_closing = trimmed == b'/' || tag_lower == b"embed";
                if !is_self_closing && tag_lower.len() <= drop_tag_buf.len() {
                    drop_tag_buf[..tag_lower.len()].copy_from_slice(tag_lower);
                    drop_tag_len = tag_lower.len();
                    drop_depth = 1;
                }
            }
            i = gt + 1;
            continue;
        }

        if is_drop_tag_only(tag_lower) {
            i = gt + 1;
            continue;
        }

        // `tag_lower` is guaranteed valid ASCII `[a-z0-9:-]+`.
        let tag_str = std::str::from_utf8(tag_lower).unwrap();
        if is_close {
            out.push_str("</");
            out.push_str(tag_str);
            out.push('>');
        } else {
            out.push('<');
            out.push_str(tag_str);
            let self_closing = if name_end < gt {
                write_sanitized_attributes(&s[name_end..gt], &mut out, &mut attr_name_buf)
            } else {
                false
            };
            if self_closing {
                out.push_str(" />");
            } else {
                out.push('>');
            }
        }
        i = gt + 1;
    }

    out
}

// ===============================================================================================================
// HTML Text / Attribute Escapers & linkedom HTML Fragment Normalizer

#[inline]
pub fn escape_html_text(s: &str, out: &mut String) {
    let bytes = s.as_bytes();
    let mut last = 0usize;
    while let Some(rel) = simd::find_byte4(&bytes[last..], b'&', b'<', b'>', 0xC2) {
        let i = last + rel;
        if bytes[i] == 0xC2 {
            if i + 1 < bytes.len() && bytes[i + 1] == 0xA0 {
                if i > last {
                    out.push_str(&s[last..i]);
                }
                out.push_str("&#160;");
                last = i + 2;
            } else {
                // Other U+0080..U+00BF UTF-8 codepoint: copy through intact up to end of char
                let ch_end = i + 2;
                if ch_end > last {
                    let safe_end = ch_end.min(bytes.len());
                    out.push_str(&s[last..safe_end]);
                    last = safe_end;
                }
            }
            continue;
        }
        if i > last {
            out.push_str(&s[last..i]);
        }
        let rep = match bytes[i] {
            b'&' => "&amp;",
            b'<' => "&lt;",
            _ => "&gt;",
        };
        out.push_str(rep);
        last = i + 1;
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
}

/// Escapes an HTML attribute value matching `linkedom`'s HTML serializer (`ignoreCase = true`),
/// where only `"` is escaped to `&quot;`.
#[inline]
pub fn escape_html_attr(s: &str, out: &mut String) {
    let bytes = s.as_bytes();
    let mut last = 0usize;
    while let Some(rel) = simd::find_byte(&bytes[last..], b'"') {
        let i = last + rel;
        if i > last {
            out.push_str(&s[last..i]);
        }
        out.push_str("&quot;");
        last = i + 1;
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
}

#[inline]
pub fn escape_attr_decoded(s: &str, out: &mut String) {
    let dec = decode_html_strict(s);
    escape_html_attr(dec.as_ref(), out);
}

#[inline]
pub fn escape_text_decoded(s: &str, out: &mut String) {
    let dec = decode_html_strict(s);
    escape_html_text(dec.as_ref(), out);
}

#[inline]
fn is_linkedom_empty_attr(lower: &str) -> bool {
    matches!(
        lower,
        "allowfullscreen"
            | "allowpaymentrequest"
            | "async"
            | "autofocus"
            | "autoplay"
            | "checked"
            | "class"
            | "contenteditable"
            | "controls"
            | "default"
            | "defer"
            | "disabled"
            | "draggable"
            | "formnovalidate"
            | "hidden"
            | "id"
            | "ismap"
            | "itemscope"
            | "loop"
            | "multiple"
            | "muted"
            | "nomodule"
            | "novalidate"
            | "open"
            | "playsinline"
            | "readonly"
            | "required"
            | "reversed"
            | "selected"
            | "style"
            | "truespeed"
    )
}

#[inline]
fn ascii_lower_stack<'a>(raw: &str, buf: &'a mut [u8; 32]) -> Option<&'a str> {
    let b = raw.as_bytes();
    if b.len() > buf.len() {
        return None;
    }
    for (k, &ch) in b.iter().enumerate() {
        buf[k] = ch.to_ascii_lowercase();
    }
    // SAFETY: Lowercasing ASCII bytes preserves valid UTF-8.
    Some(unsafe { core::str::from_utf8_unchecked(&buf[..b.len()]) })
}

#[inline]
pub fn write_normalized_attrs(attrs_raw: &str, out: &mut String) {
    let bytes = attrs_raw.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    let mut lower_buf = [0u8; 32];
    while i < n {
        while i < n && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= n {
            break;
        }
        let name_start = i;
        while i < n && !bytes[i].is_ascii_whitespace() && bytes[i] != b'=' && bytes[i] != b'/' {
            i += 1;
        }
        let name = &attrs_raw[name_start..i];
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let val_raw = if i < n && bytes[i] == b'=' {
            i += 1;
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < n && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                i += 1;
                let vs = i;
                if let Some(rel) = simd::find_byte(&bytes[i..], q) {
                    let val = &attrs_raw[vs..i + rel];
                    i += rel + 1;
                    val
                } else {
                    let val = &attrs_raw[vs..n];
                    i = n;
                    val
                }
            } else {
                let vs = i;
                while i < n && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                &attrs_raw[vs..i]
            }
        } else {
            ""
        };

        let val_decoded = decode_html_strict(val_raw);
        if val_decoded.is_empty() {
            let owned_lower;
            let name_lower: &str = match ascii_lower_stack(name, &mut lower_buf) {
                Some(s) => s,
                None => {
                    owned_lower = name.to_ascii_lowercase();
                    owned_lower.as_str()
                }
            };
            if matches!(name_lower, "style" | "class" | "id") {
                continue;
            }
            out.push(' ');
            out.push_str(name);
            if !is_linkedom_empty_attr(name_lower) {
                out.push_str("=\"\"");
            }
        } else {
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            escape_html_attr(val_decoded.as_ref(), out);
            out.push('"');
        }
    }
}

#[inline]
fn find_tag_gt(bytes: &[u8], start: usize) -> Option<(usize, bool)> {
    let mut i = start;
    let n = bytes.len();
    let mut quote = 0u8;
    while i < n {
        if quote != 0 {
            let rel = simd::find_byte(&bytes[i..], quote)?;
            i += rel + 1;
            quote = 0;
        } else {
            let rel = simd::find_byte3(&bytes[i..], b'>', b'"', b'\'')?;
            i += rel;
            let b = bytes[i];
            if b == b'>' {
                let mut prev = i;
                while prev > start && bytes[prev - 1].is_ascii_whitespace() {
                    prev -= 1;
                }
                let self_close = prev > start && bytes[prev - 1] == b'/';
                return Some((i, self_close));
            }
            quote = b;
            i += 1;
        }
    }
    None
}

fn find_closing_tag_ci(raw: &str, from: usize, tag_lower: &str) -> Option<(usize, usize)> {
    let bytes = raw.as_bytes();
    let n = bytes.len();
    let tl = tag_lower.as_bytes();
    let mut i = from;
    while i + 2 + tl.len() < n {
        let rel = simd::find_byte(&bytes[i..], b'<')?;
        i += rel;
        if i + 2 + tl.len() < n
            && bytes[i + 1] == b'/'
            && bytes[i + 2..i + 2 + tl.len()].eq_ignore_ascii_case(tl)
        {
            let after = i + 2 + tl.len();
            if bytes[after] == b'>' || bytes[after].is_ascii_whitespace() {
                if let Some(rel_gt) = simd::find_byte(&bytes[after..], b'>') {
                    return Some((i, after + rel_gt + 1));
                }
            }
        }
        i += 1;
    }
    None
}

pub fn normalize_linkedom_html(raw: &str, out: &mut String) {
    let bytes = raw.as_bytes();
    if simd::find_byte4(bytes, b'<', b'&', b'>', 0xC2).is_none() {
        out.push_str(raw);
        return;
    }
    let n = bytes.len();
    let mut i = 0usize;
    let mut svg_depth = 0u32;
    let mut tag_lower_buf = [0u8; 32];

    while i < n {
        let Some(rel) = simd::find_byte(&bytes[i..], b'<') else {
            escape_text_decoded(&raw[i..], out);
            break;
        };
        let lt = i + rel;
        if lt > i {
            escape_text_decoded(&raw[i..lt], out);
        }
        if lt + 1 >= n {
            out.push_str("&lt;");
            break;
        }
        // HTML comment `<!-- ... -->`
        if bytes[lt..].starts_with(b"<!--") {
            let end = raw[lt + 4..]
                .find("-->")
                .map(|p| lt + 4 + p + 3)
                .unwrap_or(n);
            out.push_str(&raw[lt..end]);
            i = end;
            continue;
        }
        // Closing tag `</tag>`
        if bytes[lt + 1] == b'/' {
            let ns = lt + 2;
            if ns < n && bytes[ns].is_ascii_alphabetic() {
                let mut ne = ns + 1;
                while ne < n
                    && (bytes[ne].is_ascii_alphanumeric() || bytes[ne] == b'-' || bytes[ne] == b':')
                {
                    ne += 1;
                }
                if let Some(rel_gt) = simd::find_byte(&bytes[ne..], b'>') {
                    let tag_raw = &raw[ns..ne];
                    let owned_lower;
                    let tag_lower: &str = match ascii_lower_stack(tag_raw, &mut tag_lower_buf) {
                        Some(s) => s,
                        None => {
                            owned_lower = tag_raw.to_ascii_lowercase();
                            owned_lower.as_str()
                        }
                    };
                    out.push_str("</");
                    if svg_depth > 0 {
                        out.push_str(tag_raw);
                        if tag_lower == "svg" {
                            svg_depth -= 1;
                        }
                    } else {
                        out.push_str(tag_lower);
                    }
                    out.push('>');
                    i = ne + rel_gt + 1;
                    continue;
                }
            }
            out.push_str("&lt;");
            i = lt + 1;
            continue;
        }
        // Opening tag `<tag ...>`
        let ns = lt + 1;
        if !bytes[ns].is_ascii_alphabetic() {
            out.push_str("&lt;");
            i = lt + 1;
            continue;
        }
        let mut ne = ns + 1;
        while ne < n
            && (bytes[ne].is_ascii_alphanumeric() || bytes[ne] == b'-' || bytes[ne] == b':')
        {
            ne += 1;
        }
        if ne < n && !bytes[ne].is_ascii_whitespace() && bytes[ne] != b'>' && bytes[ne] != b'/' {
            out.push_str("&lt;");
            i = lt + 1;
            continue;
        }
        let Some((gt, self_close)) = find_tag_gt(bytes, ne) else {
            out.push_str("&lt;");
            i = lt + 1;
            continue;
        };
        let tag_raw = &raw[ns..ne];
        let owned_lower;
        let tag_lower: &str = match ascii_lower_stack(tag_raw, &mut tag_lower_buf) {
            Some(s) => s,
            None => {
                owned_lower = tag_raw.to_ascii_lowercase();
                owned_lower.as_str()
            }
        };
        let attr_end = if self_close {
            let mut p = gt;
            while p > ne && bytes[p - 1].is_ascii_whitespace() {
                p -= 1;
            }
            p.saturating_sub(1)
        } else {
            gt
        };
        let attrs_raw = &raw[ne..attr_end];

        out.push('<');
        if svg_depth > 0 && tag_lower != "svg" {
            out.push_str(tag_raw);
        } else {
            out.push_str(tag_lower);
        }
        write_normalized_attrs(attrs_raw, out);

        if tag_lower == "svg" {
            if self_close {
                out.push_str(" />");
            } else {
                out.push('>');
                svg_depth += 1;
            }
            i = gt + 1;
            continue;
        }
        if svg_depth > 0 {
            if self_close {
                out.push_str(" />");
                i = gt + 1;
                continue;
            }
            let close_len = 3 + tag_raw.len();
            if gt + 1 + close_len <= n
                && &bytes[gt + 1..gt + 3] == b"</"
                && &bytes[gt + 3..gt + 3 + tag_raw.len()] == tag_raw.as_bytes()
                && bytes[gt + 3 + tag_raw.len()] == b'>'
            {
                out.push_str(" />");
                i = gt + 1 + close_len;
                continue;
            }
            out.push('>');
            i = gt + 1;
            continue;
        }

        out.push('>');
        if matches!(tag_lower, "script" | "style" | "textarea" | "title") && !self_close {
            if let Some((body_end, close_end)) = find_closing_tag_ci(raw, gt + 1, tag_lower) {
                out.push_str(&raw[gt + 1..body_end]);
                out.push_str("</");
                out.push_str(tag_lower);
                out.push('>');
                i = close_end;
                continue;
            }
        }
        i = gt + 1;
    }
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn bench_html_kernels() {
        let mut html = String::with_capacity(24_000);
        for i in 0..60 {
            html.push_str(&format!(
                r#"<h2 id="sec-{i}">Section {i} &amp; Overview</h2><p class="lead" style="color: #222; margin: 8px 0">Spooky renders <strong>Ghost 6.80</strong> content at edge speed with <a href="https://blog.spooky.sh/p/{i}" target="_blank">links &amp; entities</a> and images.</p><figure class="kg-card kg-image-card"><img src="https://blog.spooky.sh/img-{i}.jpg" alt="Alt {i}" loading="lazy" /></figure>"#
            ));
        }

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
            eprintln!("[bench:spooky-html] {name:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)");
        }

        run("normalize_linkedom_html", html.len(), 2_000, || {
            let mut out = String::with_capacity(html.len());
            normalize_linkedom_html(black_box(&html), &mut out);
            out.len()
        });
        run("sanitize_sandbox_html", html.len(), 2_000, || {
            sanitize_sandbox_html(black_box(&html)).len()
        });
        run("scan_spooky_directives", html.len(), 5_000, || {
            scan_spooky_directives(black_box(&html)).len()
        });
        run("extract_search_document", html.len(), 2_000, || {
            extract_search_document(black_box(&html)).len()
        });
        run("downsize_html (120w)", html.len(), 3_000, || {
            downsize_html(black_box(&html), 120, 0).len()
        });
        run("plaintext + reading_minutes", html.len(), 3_000, || {
            let (pt, rt) = plaintext_and_reading_minutes(black_box(&html), 2);
            pt.len() + rt as usize
        });
    }

    #[test]
    fn test_fused_plaintext_and_reading_minutes_exact_parity() {
        let samples = [
            "",
            "<p>Hello world &amp; friends!</p><img src=\"a.png\">",
            "<!-- comment --><p>日本語のテキストと English words 123</p><script>var x = 1;</script><p>End &lt;ok&gt;</p>",
            "<p>Bare < less than <b>bold</b></p><img src=\"1.jpg\"><img src=\"2.jpg\">",
        ];
        for s in samples {
            for add in [0, 1, 12] {
                let (pt, rt) = plaintext_and_reading_minutes(s, add);
                assert_eq!(pt, html_to_plaintext(s), "plaintext mismatch on {s:?}");
                assert_eq!(rt, reading_minutes(s, add), "reading_minutes mismatch on {s:?} add={add}");
            }
        }
    }
}
