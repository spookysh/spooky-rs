//! Full Ghost 6.79.0 (`@tryghost/kg-default-nodes@2.4.0`) Lexical card renderers in pure Rust.

use spooky_html::{
    decode_html_strict, encode_uri_component, escape_attr_decoded, escape_html_attr,
    escape_html_text, escape_text_decoded, node_slugify, normalize_linkedom_html,
    write_normalized_attrs,
};
use spooky_json::{push_f64_compact, push_i64, push_u64, JsonRef};
use spooky_simd as simd;

// ===============================================================================================================
// Low-level HTML / URL / Color / Size utilities matching @tryghost/kg-default-nodes/utils/*

fn json_as_f64_or(v: Option<JsonRef<'_, '_>>, default: f64) -> f64 {
    match v.and_then(|x| x.as_f64()) {
        Some(f) if f.is_finite() => f,
        _ => {
            if let Some(s) = v.and_then(|x| x.as_str()) {
                parse_simple_f64(s.trim()).unwrap_or(default)
            } else {
                default
            }
        }
    }
}

fn parse_simple_f64(s: &str) -> Option<f64> {
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    let (neg, mut i) = if bytes[0] == b'-' {
        (true, 1)
    } else if bytes[0] == b'+' {
        (false, 1)
    } else {
        (false, 0)
    };
    if i >= bytes.len() {
        return None;
    }
    let mut int_val: f64 = 0.0;
    let mut has_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        has_digit = true;
        int_val = int_val * 10.0 + ((bytes[i] - b'0') as f64);
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        let mut div = 10.0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            has_digit = true;
            int_val += ((bytes[i] - b'0') as f64) / div;
            div *= 10.0;
            i += 1;
        }
    }
    if !has_digit || i != bytes.len() {
        return None;
    }
    Some(if neg { -int_val } else { int_val })
}

fn push_json_str_or_num(v: Option<JsonRef<'_, '_>>, fallback: &str, out: &mut String) {
    let Some(val) = v else {
        out.push_str(fallback);
        return;
    };
    if let Some(s) = val.as_str() {
        escape_attr_decoded(s, out);
    } else if let Some(n) = val.as_i64() {
        push_i64(out, n);
    } else if let Some(f) = val.as_f64() {
        push_f64_compact(f, out);
    } else if let Some(b) = val.as_bool() {
        out.push_str(if b { "true" } else { "false" });
    } else {
        out.push_str(fallback);
    }
}

/// Exact `@tryghost/kg-default-nodes/utils/css-url.js`.
fn kg_css_url(url: &str, out: &mut String) {
    out.push_str("url('");
    let decoded = decode_html_strict(url);
    let trimmed = decoded
        .as_ref()
        .trim_matches(|c: char| (c as u32) <= 0x20);
    for ch in trimmed.chars() {
        if matches!(ch, '\t' | '\n' | '\r') {
            continue;
        }
        let code = ch as u32;
        if ch == '\'' {
            out.push_str("%27");
        } else if ch == '"' || ch == '\\' || ch.is_whitespace() || code <= 0x1F || code == 0x7F {
            let mut buf = [0u8; 4];
            let s = ch.encode_utf8(&mut buf);
            encode_uri_component(s, out);
        } else {
            out.push(ch);
        }
    }
    out.push_str("')");
}

/// Exact `@tryghost/kg-default-nodes/utils/sanitize-color.js`.
fn sanitize_color<'a>(color: Option<&'a str>, fallback: &'a str) -> &'a str {
    let Some(raw) = color else {
        return fallback;
    };
    let s = raw.trim();
    if is_valid_css_color(s) {
        s
    } else {
        fallback
    }
}

fn is_valid_css_color(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() {
        return false;
    }
    if b[0] == b'#' {
        let hex_len = b.len() - 1;
        return (3..=8).contains(&hex_len) && b[1..].iter().all(|c| c.is_ascii_hexdigit());
    }
    if let Some(open) = s.find('(') {
        if !s.ends_with(')') {
            return false;
        }
        let fname = &s[..open];
        let valid_fn = fname.eq_ignore_ascii_case("rgb")
            || fname.eq_ignore_ascii_case("rgba")
            || fname.eq_ignore_ascii_case("hsl")
            || fname.eq_ignore_ascii_case("hsla")
            || fname.eq_ignore_ascii_case("hwb")
            || fname.eq_ignore_ascii_case("lab")
            || fname.eq_ignore_ascii_case("lch")
            || fname.eq_ignore_ascii_case("oklab")
            || fname.eq_ignore_ascii_case("oklch")
            || fname.eq_ignore_ascii_case("color");
        if !valid_fn {
            return false;
        }
        let inner = &s[open + 1..s.len() - 1];
        return !inner.is_empty()
            && inner.bytes().all(|c| {
                c.is_ascii_alphanumeric()
                    || matches!(c, b'_' | b' ' | b'\t' | b'.' | b',' | b'%' | b'/' | b'+' | b'-')
            });
    }
    b[0].is_ascii_alphabetic()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

/// Matches `/^(?:[a-zA-Z\d-]+|#(?:[a-fA-F\d]{3}|[a-fA-F\d]{6}))$/`.
fn is_cta_color(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() {
        return false;
    }
    if b[0] == b'#' {
        let hex_len = b.len() - 1;
        return (hex_len == 3 || hex_len == 6) && b[1..].iter().all(|c| c.is_ascii_hexdigit());
    }
    b.iter().all(|c| c.is_ascii_alphanumeric() || *c == b'-')
}

fn is_alnum_dash(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Exact `bytesToSize` from `utils/size-byte-converter.js`.
fn push_bytes_to_size(bytes: f64, out: &mut String) {
    if !bytes.is_finite() || bytes <= 0.0 {
        out.push_str("0 Byte");
        return;
    }
    const SIZES: [&str; 5] = ["Bytes", "KB", "MB", "GB", "TB"];
    let idx = (bytes.ln() / 1024.0_f64.ln()).floor().clamp(0.0, 4.0) as usize;
    let divisor = 1024.0_f64.powi(idx as i32);
    let rounded = ((bytes / divisor) + 0.5).floor() as u64;
    push_u64(out, rounded);
    out.push(' ');
    out.push_str(SIZES[idx]);
}

fn push_formatted_duration(duration: f64, out: &mut String) {
    let d = if duration.is_finite() && duration >= 0.0 {
        duration
    } else {
        0.0
    };
    let minutes = (d / 60.0).floor() as u64;
    let seconds = (d - (minutes as f64) * 60.0).floor() as u64;
    push_u64(out, minutes);
    out.push(':');
    if seconds < 10 {
        out.push('0');
    }
    push_u64(out, seconds);
}

// ===============================================================================================================
// Visibility gating (`utils/visibility.js`)

const ALL_MEMBERS_SEGMENT: &str = "status:free,status:-free";
const PAID_MEMBERS_SEGMENT: &str = "status:-free";
const FREE_MEMBERS_SEGMENT: &str = "status:free";
const NO_MEMBERS_SEGMENT: &str = "";

#[derive(Clone, Copy)]
struct WebVisibility {
    non_member: bool,
    member_segment: &'static str,
}

fn match_member_segment(s: &str) -> Option<&'static str> {
    match s {
        "" => Some(NO_MEMBERS_SEGMENT),
        "status:free,status:-free" => Some(ALL_MEMBERS_SEGMENT),
        "status:free" => Some(FREE_MEMBERS_SEGMENT),
        "status:-free" => Some(PAID_MEMBERS_SEGMENT),
        _ => None,
    }
}

fn resolve_web_visibility_val(vis_opt: Option<JsonRef<'_, '_>>, is_transistor: bool) -> WebVisibility {
    let Some(vis) = vis_opt else {
        return if is_transistor {
            WebVisibility {
                non_member: false,
                member_segment: ALL_MEMBERS_SEGMENT,
            }
        } else {
            WebVisibility {
                non_member: true,
                member_segment: ALL_MEMBERS_SEGMENT,
            }
        };
    };
    if vis.is_null() || !vis.is_object() {
        return if is_transistor {
            WebVisibility {
                non_member: false,
                member_segment: ALL_MEMBERS_SEGMENT,
            }
        } else {
            WebVisibility {
                non_member: true,
                member_segment: ALL_MEMBERS_SEGMENT,
            }
        };
    }

    let has_new_web = vis
        .get("web")
        .is_some_and(|w| w.get("nonMember").is_some() && w.get("memberSegment").is_some_and(|m| !m.is_null()));
    let has_new_email = vis
        .get("email")
        .is_some_and(|e| e.get("memberSegment").is_some_and(|m| !m.is_null()));

    let (raw_non_member, raw_segment) = if has_new_web && has_new_email {
        let web = vis.get("web").unwrap();
        let nm = web.get("nonMember").and_then(|v| v.as_bool()) == Some(true);
        let seg = web.get("memberSegment").and_then(|v| v.as_str()).unwrap_or("");
        (nm, seg)
    } else {
        // migrateOldVisibilityFormat
        let show_on_web = vis.get("showOnWeb").filter(|v| !v.is_null());
        let email_only = vis.get("emailOnly").filter(|v| !v.is_null());
        if show_on_web.is_none() && email_only.is_none() {
            (true, ALL_MEMBERS_SEGMENT)
        } else if let Some(eo) = email_only {
            let is_email_only = eo.as_bool() == Some(true);
            (!is_email_only, if is_email_only { NO_MEMBERS_SEGMENT } else { ALL_MEMBERS_SEGMENT })
        } else {
            let sw = show_on_web.and_then(|v| v.as_bool()) == Some(true);
            (sw, if sw { ALL_MEMBERS_SEGMENT } else { NO_MEMBERS_SEGMENT })
        }
    };

    if let Some(valid_seg) = match_member_segment(raw_segment) {
        WebVisibility {
            non_member: raw_non_member,
            member_segment: valid_seg,
        }
    } else {
        WebVisibility {
            non_member: false,
            member_segment: NO_MEMBERS_SEGMENT,
        }
    }
}

#[inline]
fn render_with_visibility_opt(
    vis: Option<JsonRef<'_, '_>>,
    is_transistor: bool,
    out: &mut String,
    render_body: impl FnOnce(&mut String),
) {
    if vis.is_none() && !is_transistor {
        render_body(out);
        return;
    }
    let web = resolve_web_visibility_val(vis, is_transistor);
    if !web.non_member && web.member_segment.is_empty() {
        return;
    }
    let restricted = !web.non_member || web.member_segment != ALL_MEMBERS_SEGMENT;
    if restricted {
        out.push_str("\n<!--kg-gated-block:begin nonMember:");
        out.push_str(if web.non_member { "true" } else { "false" });
        out.push_str(" memberSegment:\"");
        out.push_str(web.member_segment);
        out.push_str("\" -->");
        render_body(out);
        out.push_str("<!--kg-gated-block:end-->\n");
    } else {
        render_body(out);
    }
}

#[inline]
fn render_with_visibility(
    node: JsonRef<'_, '_>,
    is_transistor: bool,
    out: &mut String,
    render_body: impl FnOnce(&mut String),
) {
    render_with_visibility_opt(node.get("visibility"), is_transistor, out, render_body);
}

// ===============================================================================================================
// Mini DOM cleaners: `clean_dom_callout` (CalloutNode) & `clean_basic_html` (CallToActionNode sponsorLabel)

fn is_callout_allowed_tag(tag_lower: &str) -> bool {
    matches!(
        tag_lower,
        "a" | "strong"
            | "em"
            | "b"
            | "i"
            | "br"
            | "code"
            | "mark"
            | "s"
            | "del"
            | "u"
            | "sup"
            | "sub"
    )
}

fn clean_dom_callout(raw: &str, out: &mut String) {
    let bytes = raw.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        let Some(rel) = simd::find_byte(&bytes[i..], b'<') else {
            escape_text_decoded(&raw[i..], out);
            break;
        };
        let lt = i + rel;
        if lt > i {
            escape_text_decoded(&raw[i..lt], out);
        }
        let Some(rel_gt) = simd::find_byte(&bytes[lt + 1..], b'>') else {
            escape_text_decoded(&raw[lt..], out);
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inner = &raw[lt + 1..gt];
        let trimmed = inner.trim();
        let is_close = trimmed.starts_with('/');
        let name_slice = if is_close {
            trimmed[1..].trim_start()
        } else {
            trimmed
        };
        let name_len = name_slice
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .count();
        let tag_lower = name_slice[..name_len].to_ascii_lowercase();
        if is_callout_allowed_tag(&tag_lower) {
            if is_close {
                out.push_str("</");
                out.push_str(&tag_lower);
                out.push('>');
            } else {
                let attrs = name_slice[name_len..].trim_end_matches('/');
                out.push('<');
                out.push_str(&tag_lower);
                write_normalized_attrs(attrs, out);
                out.push('>');
            }
        }
        i = gt + 1;
    }
}

#[derive(Clone)]
enum MiniNode {
    Text(String),
    Elem {
        tag: String,
        attrs: String,
        void: bool,
        children: Vec<MiniNode>,
    },
}

fn is_html_void(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

fn parse_mini_html(raw: &str) -> Vec<MiniNode> {
    let mut stack: Vec<(String, String, Vec<MiniNode>)> = vec![(String::new(), String::new(), Vec::new())];
    let bytes = raw.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        let Some(rel) = simd::find_byte(&bytes[i..], b'<') else {
            let decoded = decode_html_strict(&raw[i..]);
            stack.last_mut().unwrap().2.push(MiniNode::Text(decoded.into_owned()));
            break;
        };
        let lt = i + rel;
        if lt > i {
            let decoded = decode_html_strict(&raw[i..lt]);
            stack.last_mut().unwrap().2.push(MiniNode::Text(decoded.into_owned()));
        }
        let Some(rel_gt) = simd::find_byte(&bytes[lt + 1..], b'>') else {
            let decoded = decode_html_strict(&raw[lt..]);
            stack.last_mut().unwrap().2.push(MiniNode::Text(decoded.into_owned()));
            break;
        };
        let gt = lt + 1 + rel_gt;
        let inner = raw[lt + 1..gt].trim();
        i = gt + 1;
        if inner.is_empty() || inner.starts_with('!') || inner.starts_with('?') {
            continue;
        }
        if let Some(rest) = inner.strip_prefix('/') {
            let name_len = rest
                .trim_start()
                .bytes()
                .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
                .count();
            let close_tag = rest.trim_start()[..name_len].to_ascii_lowercase();
            if let Some(idx) = stack.iter().rposition(|(t, _, _)| t == &close_tag) {
                if idx > 0 {
                    while stack.len() > idx {
                        let (tag, attrs, children) = stack.pop().unwrap();
                        stack.last_mut().unwrap().2.push(MiniNode::Elem {
                            tag,
                            attrs,
                            void: false,
                            children,
                        });
                    }
                }
            }
            continue;
        }
        let name_len = inner
            .bytes()
            .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
            .count();
        if name_len == 0 {
            continue;
        }
        let tag = inner[..name_len].to_ascii_lowercase();
        let self_close = inner.ends_with('/');
        let attrs_raw = if self_close {
            &inner[name_len..inner.len() - 1]
        } else {
            &inner[name_len..]
        };
        let void = is_html_void(&tag);
        if void || self_close {
            stack.last_mut().unwrap().2.push(MiniNode::Elem {
                tag,
                attrs: attrs_raw.to_string(),
                void,
                children: Vec::new(),
            });
        } else {
            stack.push((tag, attrs_raw.to_string(), Vec::new()));
        }
    }
    while stack.len() > 1 {
        let (tag, attrs, children) = stack.pop().unwrap();
        stack.last_mut().unwrap().2.push(MiniNode::Elem {
            tag,
            attrs,
            void: false,
            children,
        });
    }
    stack.pop().unwrap().2
}

fn mini_text_content(nodes: &[MiniNode], out: &mut String) {
    for n in nodes {
        match n {
            MiniNode::Text(t) => out.push_str(t),
            MiniNode::Elem { children, .. } => mini_text_content(children, out),
        }
    }
}

fn filter_empty_mini_nodes(nodes: Vec<MiniNode>) -> Vec<MiniNode> {
    let mut out = Vec::with_capacity(nodes.len());
    for n in nodes {
        match n {
            MiniNode::Text(t) => out.push(MiniNode::Text(t)),
            MiniNode::Elem {
                tag,
                attrs,
                void,
                children,
            } => {
                let mut tc = String::new();
                mini_text_content(&children, &mut tc);
                let non_zwnj = tc.trim().replace('\u{200C}', "");
                if non_zwnj.trim().is_empty() {
                    if !tc.is_empty() {
                        out.push(MiniNode::Text(" ".to_string()));
                    }
                } else {
                    out.push(MiniNode::Elem {
                        tag,
                        attrs,
                        void,
                        children: filter_empty_mini_nodes(children),
                    });
                }
            }
        }
    }
    out
}

fn serialize_mini_nodes(nodes: &[MiniNode], out: &mut String) {
    for n in nodes {
        match n {
            MiniNode::Text(t) => escape_html_text(t, out),
            MiniNode::Elem {
                tag,
                attrs,
                void,
                children,
            } => {
                out.push('<');
                out.push_str(tag);
                write_normalized_attrs(attrs, out);
                out.push('>');
                if !void {
                    serialize_mini_nodes(children, out);
                    out.push_str("</");
                    out.push_str(tag);
                    out.push('>');
                }
            }
        }
    }
}

fn clean_basic_html(raw: &str, first_child_inner: bool) -> String {
    // 1. Replace `<br\s?\/?>` with `' '`
    let mut s = String::with_capacity(raw.len());
    let b = raw.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        if i + 3 < b.len()
            && b[i] == b'<'
            && (b[i + 1] | 0x20) == b'b'
            && (b[i + 2] | 0x20) == b'r'
        {
            let mut p = i + 3;
            if p < b.len() && b[p].is_ascii_whitespace() {
                p += 1;
            }
            if p < b.len() && b[p] == b'/' {
                p += 1;
            }
            if p < b.len() && b[p] == b'>' {
                s.push(' ');
                i = p + 1;
                continue;
            }
        }
        let ch = raw[i..].chars().next().unwrap();
        s.push(ch);
        i += ch.len_utf8();
    }

    // 2. Collapse /(\s|&nbsp;){2,}/g -> ' ' and strip leading/trailing &nbsp;
    let mut collapsed = String::with_capacity(s.len());
    let sb = s.as_bytes();
    let mut j = 0usize;
    let mut ws_run = 0usize;
    while j < sb.len() {
        if sb[j].is_ascii_whitespace() {
            ws_run += 1;
            j += 1;
        } else if sb[j..].starts_with(b"&nbsp;") {
            if ws_run == 0 {
                collapsed.push_str("&nbsp;");
            } else {
                // Previous ws + &nbsp; = 2+ spaces -> collapse to ' '
                let _ = collapsed.pop(); // remove pending single ws if we pushed one
            }
            ws_run += 1;
            j += 6;
            // Ensure single space when run > 1
            if ws_run >= 2 {
                if collapsed.ends_with("&nbsp;") {
                    collapsed.truncate(collapsed.len() - 6);
                }
                if !collapsed.ends_with(' ') {
                    collapsed.push(' ');
                }
            }
        } else {
            if ws_run == 1 && !collapsed.ends_with("&nbsp;") {
                collapsed.push(' ');
            } else if ws_run >= 2 && !collapsed.ends_with(' ') {
                if collapsed.ends_with("&nbsp;") {
                    collapsed.truncate(collapsed.len() - 6);
                }
                collapsed.push(' ');
            }
            ws_run = 0;
            let ch = s[j..].chars().next().unwrap();
            collapsed.push(ch);
            j += ch.len_utf8();
        }
    }
    let clean = collapsed
        .trim()
        .strip_prefix("&nbsp;")
        .unwrap_or(collapsed.trim());
    let clean = clean
        .strip_suffix("&nbsp;")
        .or_else(|| clean.strip_suffix("&nbsp"))
        .unwrap_or(clean)
        .trim();
    if clean.is_empty() {
        return String::new();
    }

    let nodes = parse_mini_html(clean);
    let mut total_tc = String::new();
    mini_text_content(&nodes, &mut total_tc);
    if total_tc.is_empty() {
        return String::new();
    }
    let filtered = filter_empty_mini_nodes(nodes);
    let mut out = String::with_capacity(clean.len());
    if first_child_inner {
        if let Some(MiniNode::Elem { children, .. }) = filtered.first() {
            serialize_mini_nodes(children, &mut out);
        } else {
            serialize_mini_nodes(&filtered, &mut out);
        }
    } else {
        serialize_mini_nodes(&filtered, &mut out);
    }
    let trimmed = out.trim();
    if trimmed.len() == out.len() {
        out
    } else {
        trimmed.to_string()
    }
}

/// Applies `@tryghost/kg-default-nodes` `_oneline` collapsing for Header v1 heading/subheader HTML
/// embedded as `\n                ${val}\n            ` before passing through `linkedom`.
fn append_header_v1_inner(raw: &str, out: &mut String) {
    // Fast single-pass oneline + `>\s+<` / `\s+>` collapse into one buffer.
    let bytes = raw.as_bytes();
    let n = bytes.len();
    let mut collapsed = String::with_capacity(n + 2);
    // Track virtual leading `' '` (matches original `format!(" {raw} ")`).
    let mut pending_ws = true;
    let mut last_was_gt = false;
    let mut i = 0usize;

    while i < n {
        let b = bytes[i];
        if b == b'\n' {
            let mut j = i + 1;
            while j < n && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j > i + 1 {
                // `\n\s+` collapses to `' '` unless eliminated by `>` rules
                if !last_was_gt {
                    pending_ws = true;
                }
                i = j;
                continue;
            }
            // Bare `\n` not followed by ws
            if pending_ws {
                collapsed.push(' ');
                pending_ws = false;
            }
            collapsed.push('\n');
            last_was_gt = false;
            i += 1;
        } else if b == b'>' {
            // `\s+>` collapses to `>`
            pending_ws = false;
            collapsed.push('>');
            let mut p = i + 1;
            while p < n && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p < n && bytes[p] == b'<' && p > i + 1 {
                last_was_gt = true;
                i = p;
                continue;
            }
            last_was_gt = true;
            i += 1;
        } else if b.is_ascii_whitespace() {
            let mut p = i + 1;
            while p < n && bytes[p].is_ascii_whitespace() {
                p += 1;
            }
            if p < n && bytes[p] == b'>' {
                pending_ws = false;
                i = p;
                continue;
            }
            if pending_ws {
                collapsed.push(' ');
                pending_ws = false;
            }
            collapsed.push(b as char);
            last_was_gt = false;
            i += 1;
        } else {
            if pending_ws && !(collapsed.is_empty() && b == b'<') {
                collapsed.push(' ');
            }
            pending_ws = false;
            last_was_gt = false;
            let start = i;
            i += 1;
            while i < n && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                i += 1;
            }
            collapsed.push_str(&raw[start..i]);
        }
    }
    // Virtual trailing `' '` unless ends with `>`
    if !collapsed.ends_with('>') {
        collapsed.push(' ');
    }
    let mut s = collapsed.as_str();
    if s.trim_start().starts_with('<') {
        s = s.trim_start();
    }
    if s.trim_end().ends_with('>') {
        s = s.trim_end();
    }
    normalize_linkedom_html(s, out);
}

// ===============================================================================================================
// Image / Gallery / Header v2 Srcset Builder (Local + Unsplash)

/// Zero-allocation check matching `@tryghost/kg-default-nodes` `isLocalContentImage`.
#[inline]
pub fn is_local_content_image(src: &str, site_url: &str) -> bool {
    let normalized = site_url.strip_suffix('/').unwrap_or(site_url);
    if !normalized.is_empty() {
        if let Some(after) = src.strip_prefix(normalized) {
            return if let Some(rest) = after.strip_prefix("__GHOST_URL__") {
                rest.starts_with("/content/images/") || rest.starts_with("content/images/")
            } else if after.starts_with('/') {
                after.contains("/content/images/")
            } else {
                false
            };
        }
        if let Some(idx) = src.find(normalized) {
            // `src` with `normalized` removed at `idx > 0`: prefix is `&src[..idx]`
            let prefix = &src[..idx];
            let suffix = &src[idx + normalized.len()..];
            if let Some(rest) = prefix.strip_prefix("__GHOST_URL__") {
                if rest.is_empty() {
                    return suffix.starts_with("/content/images/") || suffix.starts_with("content/images/");
                }
                return rest.starts_with("/content/images/") || rest.starts_with("content/images/");
            }
            if prefix.starts_with('/') {
                return prefix.contains("/content/images/") || suffix.contains("/content/images/");
            }
            return false;
        }
    }
    if let Some(rest) = src.strip_prefix("__GHOST_URL__") {
        rest.starts_with("/content/images/") || rest.starts_with("content/images/")
    } else if src.starts_with('/') {
        src.contains("/content/images/")
    } else {
        false
    }
}

fn replace_unsplash_w(src: &str, width: u64, out: &mut String) {
    let (without_hash, hash) = match src.find('#') {
        Some(h) => (&src[..h], &src[h..]),
        None => (src, ""),
    };
    let (base, query) = match without_hash.find('?') {
        Some(q) => (&without_hash[..q], Some(&without_hash[q + 1..])),
        None => (without_hash, None),
    };
    out.push_str(base);
    out.push('?');
    let mut replaced = false;
    if let Some(q) = query {
        let mut first = true;
        for pair in q.split('&') {
            if pair.is_empty() {
                continue;
            }
            if !first {
                out.push('&');
            }
            first = false;
            if pair == "w" || pair.starts_with("w=") {
                if !replaced {
                    out.push_str("w=");
                    push_u64(out, width);
                    replaced = true;
                }
            } else {
                out.push_str(pair);
            }
        }
        if !replaced {
            if !first {
                out.push('&');
            }
            out.push_str("w=");
            push_u64(out, width);
        }
    } else {
        out.push_str("w=");
        push_u64(out, width);
    }
    out.push_str(hash);
}

#[derive(Clone, Copy)]
enum SrcsetKind {
    None,
    Local(usize),
    Unsplash,
}

#[inline]
fn compute_srcset_plan(src: &str, width: Option<u64>, site_url: &str) -> (SrcsetKind, [u64; 5], usize) {
    let mut avail = [0u64; 5];
    let Some(w) = width.filter(|&w| w > 0) else {
        return (SrcsetKind::None, avail, 0);
    };
    const WIDTHS: [u64; 4] = [600, 1000, 1600, 2400];
    let mut len = 0usize;
    for &sw in &WIDTHS {
        if sw <= w {
            avail[len] = sw;
            len += 1;
        }
    }
    if len == 0 {
        return (SrcsetKind::None, avail, 0);
    }
    if w > avail[len - 1] && w < 2400 {
        avail[len] = w;
        len += 1;
    }
    if is_local_content_image(src, site_url) {
        if let Some(split_pos) = src.rfind("/content/images/") {
            return (SrcsetKind::Local(split_pos), avail, len);
        }
    } else if src.contains("images.unsplash.com") {
        return (SrcsetKind::Unsplash, avail, len);
    }
    (SrcsetKind::None, avail, 0)
}

/// Streams `srcset` directly into `out` with zero `Vec` or `String` allocations.
fn write_srcset_attr(
    src: &str,
    orig_w: u64,
    kind: SrcsetKind,
    avail: &[u64],
    decode_attr: bool,
    out: &mut String,
) {
    let push_escaped = |s: &str, out: &mut String| {
        if decode_attr {
            escape_attr_decoded(s, out);
        } else {
            escape_html_attr(s, out);
        }
    };
    match kind {
        SrcsetKind::None => {}
        SrcsetKind::Local(split_pos) => {
            let images_path = &src[..split_pos + "/content/images".len()];
            let filename = &src[split_pos + "/content/images/".len()..];
            for (idx, &sw) in avail.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                if sw == orig_w {
                    push_escaped(src, out);
                } else {
                    push_escaped(images_path, out);
                    out.push_str("/size/w");
                    push_u64(out, sw);
                    out.push('/');
                    push_escaped(filename, out);
                }
                out.push(' ');
                push_u64(out, sw);
                out.push('w');
            }
        }
        SrcsetKind::Unsplash => {
            let mut tmp = String::with_capacity(src.len() + 16);
            for (idx, &sw) in avail.iter().enumerate() {
                if idx > 0 {
                    out.push_str(", ");
                }
                tmp.clear();
                replace_unsplash_w(src, sw, &mut tmp);
                push_escaped(&tmp, out);
                out.push(' ');
                push_u64(out, sw);
                out.push('w');
            }
        }
    }
}

// Shared SVG path data deduplicated in `.rodata` across Audio & Video cards.
const PLAY_ICON_PATH_D: &str = "M23.14 10.608 2.253.164A1.559 1.559 0 0 0 0 1.557v20.887a1.558 1.558 0 0 0 2.253 1.392L23.14 13.393a1.557 1.557 0 0 0 0-2.785Z";
const UNMUTE_ICON_PATH_D: &str = "M15.189 2.021a9.728 9.728 0 0 0-7.924 4.85.249.249 0 0 1-.221.133H5.25a3 3 0 0 0-3 3v2a3 3 0 0 0 3 3h1.794a.249.249 0 0 1 .221.133 9.73 9.73 0 0 0 7.924 4.85h.06a1 1 0 0 0 1-1V3.02a1 1 0 0 0-1.06-.998Z";
const MUTE_ICON_PATH_D: &str = "M16.177 4.3a.248.248 0 0 0 .073-.176v-1.1a1 1 0 0 0-1.061-1 9.728 9.728 0 0 0-7.924 4.85.249.249 0 0 1-.221.133H5.25a3 3 0 0 0-3 3v2a3 3 0 0 0 3 3h.114a.251.251 0 0 0 .177-.073ZM23.707 1.706A1 1 0 0 0 22.293.292l-22 22a1 1 0 0 0 0 1.414l.009.009a1 1 0 0 0 1.405-.009l6.63-6.631A.251.251 0 0 1 8.515 17a.245.245 0 0 1 .177.075 10.081 10.081 0 0 0 6.5 2.92 1 1 0 0 0 1.061-1V9.266a.247.247 0 0 1 .073-.176Z";

// ===============================================================================================================
// Card Renderers (All 22 Ghost Koenig Cards)

pub fn render_image_card(node: JsonRef<'_, '_>, site_url: &str, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut src = "";
    let mut card_width = "regular";
    let mut alt = "";
    let mut title = "";
    let mut caption = "";
    let mut href = "";
    let mut width: Option<u64> = None;
    let mut height: Option<u64> = None;
    let mut visibility: Option<JsonRef<'_, '_>> = None;

    for (k, v) in obj.iter() {
        match k {
            "src" => src = v.as_str().unwrap_or(""),
            "cardWidth" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() {
                        card_width = s;
                    }
                }
            }
            "alt" => alt = v.as_str().unwrap_or(""),
            "title" => title = v.as_str().unwrap_or(""),
            "caption" => caption = v.as_str().unwrap_or(""),
            "href" => href = v.as_str().unwrap_or(""),
            "width" => width = v.as_u64().filter(|&w| w > 0),
            "height" => height = v.as_u64().filter(|&h| h > 0),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    if src.trim().is_empty() {
        return;
    }

    render_with_visibility_opt(visibility, false, out, |out| {
        out.push_str("<figure class=\"kg-card kg-image-card");
        if card_width != "regular" {
            out.push_str(" kg-width-");
            escape_html_attr(card_width, out);
        }
        if !caption.is_empty() {
            out.push_str(" kg-card-hascaption");
        }
        out.push_str("\">");

        if !href.is_empty() {
            out.push_str("<a href=\"");
            escape_html_attr(href, out);
            out.push_str("\">");
        }

        let (ss_kind, ss_avail, ss_len) = compute_srcset_plan(src, width, site_url);
        let has_ss = ss_len > 0;
        let sizes: Option<&str> = if has_ss {
            if let Some(w) = width {
                if w >= 720 && card_width == "regular" {
                    Some("(min-width: 720px) 720px")
                } else if w >= 1200 && card_width == "wide" {
                    Some("(min-width: 1200px) 1200px")
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };

        out.push_str("<img");
        if let Some(sz) = sizes {
            out.push_str(" sizes=\"");
            out.push_str(sz);
            out.push('"');
        }
        if has_ss {
            out.push_str(" srcset=\"");
            write_srcset_attr(src, width.unwrap_or(0), ss_kind, &ss_avail[..ss_len], false, out);
            out.push('"');
        }
        if let (Some(w), Some(h)) = (width, height) {
            out.push_str(" height=\"");
            push_u64(out, h);
            out.push_str("\" width=\"");
            push_u64(out, w);
            out.push('"');
        }
        if !title.is_empty() {
            out.push_str(" title=\"");
            escape_html_attr(title, out);
            out.push('"');
        }
        out.push_str(" loading=\"lazy\" alt=\"");
        escape_html_attr(alt, out);
        out.push_str("\" class=\"kg-image\" src=\"");
        escape_html_attr(src, out);
        out.push_str("\">");

        if !href.is_empty() {
            out.push_str("</a>");
        }
        if !caption.is_empty() {
            out.push_str("<figcaption>");
            normalize_linkedom_html(caption, out);
            out.push_str("</figcaption>");
        }
        out.push_str("</figure>");
    });
}

pub fn render_gallery_card(node: JsonRef<'_, '_>, site_url: &str, out: &mut String) {
    struct GalleryImg<'a> {
        src: &'a str,
        width: u64,
        height: u64,
        alt: &'a str,
        title: &'a str,
        href: &'a str,
        row: usize,
    }
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut images_opt = None;
    let mut caption = "";
    let mut visibility = None;
    for (k, v) in obj.iter() {
        match k {
            "images" => images_opt = v.as_array(),
            "caption" => caption = v.as_str().unwrap_or(""),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    let Some(images_arr) = images_opt else {
        return;
    };
    let mut valid: Vec<GalleryImg<'_>> = Vec::with_capacity(images_arr.len());
    for img in images_arr {
        let Some(iobj) = img.as_object() else {
            continue;
        };
        let mut fname = "";
        let mut src = "";
        let mut w = 0u64;
        let mut h = 0u64;
        let mut row: Option<u64> = None;
        let mut alt = "";
        let mut title = "";
        let mut href = "";
        for (k, v) in iobj.iter() {
            match k {
                "fileName" => fname = v.as_str().unwrap_or(""),
                "src" => src = v.as_str().unwrap_or(""),
                "width" => w = v.as_u64().unwrap_or(0),
                "height" => h = v.as_u64().unwrap_or(0),
                "row" => row = v.as_u64(),
                "alt" => alt = v.as_str().unwrap_or(""),
                "title" => title = v.as_str().unwrap_or(""),
                "href" => href = v.as_str().unwrap_or(""),
                _ => {}
            }
        }
        if fname.trim().is_empty() || src.trim().is_empty() || w == 0 || h == 0 || row.is_none() {
            continue;
        }
        valid.push(GalleryImg {
            src,
            width: w,
            height: h,
            alt,
            title,
            href,
            row: row.unwrap() as usize,
        });
    }
    if valid.is_empty() {
        return;
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        let n = valid.len();
        let mut max_row = 0usize;
        for (idx, im) in valid.iter_mut().enumerate() {
            if n > 1 && (n % 3 == 1) && idx == n - 2 {
                im.row += 1;
            }
            if im.row > max_row {
                max_row = im.row;
            }
        }
        let mut rows: Vec<Vec<&GalleryImg<'_>>> = vec![Vec::new(); max_row + 1];
        for im in &valid {
            rows[im.row].push(im);
        }
        let non_empty_rows: Vec<&Vec<&GalleryImg<'_>>> =
            rows.iter().filter(|r| !r.is_empty()).collect();
        let row_count = non_empty_rows.len();

        out.push_str("<figure class=\"kg-card kg-gallery-card kg-width-wide");
        if !caption.is_empty() {
            out.push_str(" kg-card-hascaption");
        }
        out.push_str("\"><div class=\"kg-gallery-container\">");

        for row in non_empty_rows {
            out.push_str("<div class=\"kg-gallery-row\">");
            for image in row {
                out.push_str("<div class=\"kg-gallery-image\">");
                if !image.href.is_empty() {
                    out.push_str("<a href=\"");
                    escape_html_attr(image.href, out);
                    out.push_str("\">");
                }
                let (ss_kind, ss_avail, ss_len) =
                    compute_srcset_plan(image.src, Some(image.width), site_url);
                let has_ss = ss_len > 0;
                let sizes: Option<&str> = if has_ss && image.width >= 720 {
                    if row_count == 1 && row.len() == 1 && image.width >= 1200 {
                        Some("(min-width: 1200px) 1200px")
                    } else {
                        Some("(min-width: 720px) 720px")
                    }
                } else {
                    None
                };

                out.push_str("<img");
                if let Some(sz) = sizes {
                    out.push_str(" sizes=\"");
                    out.push_str(sz);
                    out.push('"');
                }
                if has_ss {
                    out.push_str(" srcset=\"");
                    write_srcset_attr(image.src, image.width, ss_kind, &ss_avail[..ss_len], false, out);
                    out.push('"');
                }
                if !image.title.is_empty() {
                    out.push_str(" title=\"");
                    escape_html_attr(image.title, out);
                    out.push('"');
                }
                out.push_str(" alt=\"");
                escape_html_attr(image.alt, out);
                out.push_str("\" loading=\"lazy\" height=\"");
                push_u64(out, image.height);
                out.push_str("\" width=\"");
                push_u64(out, image.width);
                out.push_str("\" src=\"");
                escape_html_attr(image.src, out);
                out.push_str("\">");

                if !image.href.is_empty() {
                    out.push_str("</a>");
                }
                out.push_str("</div>");
            }
            out.push_str("</div>");
        }
        out.push_str("</div>");
        if !caption.is_empty() {
            out.push_str("<figcaption>");
            normalize_linkedom_html(caption, out);
            out.push_str("</figcaption>");
        }
        out.push_str("</figure>");
    });
}

pub fn render_audio_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut src = "";
    let mut thumb = "";
    let mut title = "";
    let mut duration: Option<JsonRef<'_, '_>> = None;
    let mut visibility: Option<JsonRef<'_, '_>> = None;
    for (k, v) in obj.iter() {
        match k {
            "src" => src = v.as_str().unwrap_or(""),
            "thumbnailSrc" => thumb = v.as_str().unwrap_or(""),
            "title" => title = v.as_str().unwrap_or(""),
            "duration" => duration = Some(v),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    if src.trim().is_empty() {
        return;
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        let thumb_cls = if thumb.is_empty() {
            "kg-audio-thumbnail kg-audio-hide"
        } else {
            "kg-audio-thumbnail"
        };
        let empty_cls = if thumb.is_empty() {
            "kg-audio-thumbnail placeholder"
        } else {
            "kg-audio-thumbnail placeholder kg-audio-hide"
        };

        out.push_str("<div class=\"kg-card kg-audio-card\"><img class=\"");
        out.push_str(thumb_cls);
        out.push_str("\" alt=\"audio-thumbnail\" src=\"");
        escape_html_attr(thumb, out);
        out.push_str("\"><div class=\"");
        out.push_str(empty_cls);
        out.push_str("\"><svg fill=\"none\" height=\"24\" width=\"24\"><path d=\"M7.5 15.33a.75.75 0 1 0 0 1.5.75.75 0 0 0 0-1.5Zm-2.25.75a2.25 2.25 0 1 1 4.5 0 2.25 2.25 0 0 1-4.5 0ZM15 13.83a.75.75 0 1 0 0 1.5.75.75 0 0 0 0-1.5Zm-2.25.75a2.25 2.25 0 1 1 4.5 0 2.25 2.25 0 0 1-4.5 0Z\" clip-rule=\"evenodd\" fill-rule=\"evenodd\" /><path d=\"M14.486 6.81A2.25 2.25 0 0 1 17.25 9v5.579a.75.75 0 0 1-1.5 0v-5.58a.75.75 0 0 0-.932-.727.755.755 0 0 1-.059.013l-4.465.744a.75.75 0 0 0-.544.72v6.33a.75.75 0 0 1-1.5 0v-6.33a2.25 2.25 0 0 1 1.763-2.194l4.473-.746Z\" clip-rule=\"evenodd\" fill-rule=\"evenodd\" /><path d=\"M3 1.5a.75.75 0 0 0-.75.75v19.5a.75.75 0 0 0 .75.75h18a.75.75 0 0 0 .75-.75V5.133a.75.75 0 0 0-.225-.535l-.002-.002-3-2.883A.75.75 0 0 0 18 1.5H3ZM1.409.659A2.25 2.25 0 0 1 3 0h15a2.25 2.25 0 0 1 1.568.637l.003.002 3 2.883a2.25 2.25 0 0 1 .679 1.61V21.75A2.25 2.25 0 0 1 21 24H3a2.25 2.25 0 0 1-2.25-2.25V2.25c0-.597.237-1.169.659-1.591Z\" clip-rule=\"evenodd\" fill-rule=\"evenodd\" /></svg></div><div class=\"kg-audio-player-container\"><audio preload=\"metadata\" src=\"");
        escape_html_attr(src, out);
        out.push_str("\"></audio><div class=\"kg-audio-title\">");
        escape_html_text(title, out);
        out.push_str("</div><div class=\"kg-audio-player\"><button aria-label=\"Play audio\" class=\"kg-audio-play-icon\"><svg viewBox=\"0 0 24 24\"><path d=\"");
        out.push_str(PLAY_ICON_PATH_D);
        out.push_str("\" /></svg></button><button aria-label=\"Pause audio\" class=\"kg-audio-pause-icon kg-audio-hide\"><svg viewBox=\"0 0 24 24\"><rect ry=\"1.5\" rx=\"1.5\" height=\"22\" width=\"7\" y=\"1\" x=\"3\" /><rect ry=\"1.5\" rx=\"1.5\" height=\"22\" width=\"7\" y=\"1\" x=\"14\" /></svg></button><span class=\"kg-audio-current-time\">0:00</span><div class=\"kg-audio-time\">/<span class=\"kg-audio-duration\">");
        push_json_str_or_num(duration, "0", out);
        out.push_str("</span></div><input value=\"0\" max=\"100\" class=\"kg-audio-seek-slider\" type=\"range\"><button aria-label=\"Adjust playback speed\" class=\"kg-audio-playback-rate\">1\u{00D7}</button><button aria-label=\"Unmute\" class=\"kg-audio-unmute-icon\"><svg viewBox=\"0 0 24 24\"><path d=\"");
        out.push_str(UNMUTE_ICON_PATH_D);
        out.push_str("\" /></svg></button><button aria-label=\"Mute\" class=\"kg-audio-mute-icon kg-audio-hide\"><svg viewBox=\"0 0 24 24\"><path d=\"");
        out.push_str(MUTE_ICON_PATH_D);
        out.push_str("\" /></svg></button><input value=\"100\" max=\"100\" class=\"kg-audio-volume-slider\" type=\"range\"></div></div></div>");
    });
}

pub fn render_bookmark_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut url = "";
    let mut meta: Option<JsonRef<'_, '_>> = None;
    let mut caption = "";
    let mut visibility: Option<JsonRef<'_, '_>> = None;
    for (k, v) in obj.iter() {
        match k {
            "url" => url = v.as_str().unwrap_or(""),
            "metadata" => meta = Some(v),
            "caption" => caption = v.as_str().unwrap_or(""),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    if url.trim().is_empty() {
        return;
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        let mut icon = "";
        let mut title = "";
        let mut desc = "";
        let mut author = "";
        let mut publisher = "";
        let mut thumbnail = "";
        if let Some(mobj) = meta.and_then(|m| m.as_object()) {
            for (k, v) in mobj.iter() {
                match k {
                    "icon" => icon = v.as_str().unwrap_or(""),
                    "title" => title = v.as_str().unwrap_or(""),
                    "description" => desc = v.as_str().unwrap_or(""),
                    "author" => author = v.as_str().unwrap_or(""),
                    "publisher" => publisher = v.as_str().unwrap_or(""),
                    "thumbnail" => thumbnail = v.as_str().unwrap_or(""),
                    _ => {}
                }
            }
        }

        out.push_str("<figure class=\"kg-card kg-bookmark-card");
        if !caption.is_empty() {
            out.push_str(" kg-card-hascaption");
        }
        out.push_str("\"><a href=\"");
        escape_html_attr(url, out);
        out.push_str("\" class=\"kg-bookmark-container\"><div class=\"kg-bookmark-content\"><div class=\"kg-bookmark-title\">");
        escape_html_text(title, out);
        out.push_str("</div><div class=\"kg-bookmark-description\">");
        escape_html_text(desc, out);
        out.push_str("</div><div class=\"kg-bookmark-metadata\">");
        if !icon.is_empty() {
            out.push_str("<img alt=\"\" src=\"");
            escape_html_attr(icon, out);
            out.push_str("\" class=\"kg-bookmark-icon\">");
        }
        if !publisher.is_empty() {
            out.push_str("<span class=\"kg-bookmark-author\">");
            escape_html_text(publisher, out);
            out.push_str("</span>");
        }
        if !author.is_empty() {
            out.push_str("<span class=\"kg-bookmark-publisher\">");
            escape_html_text(author, out);
            out.push_str("</span>");
        }
        out.push_str("</div></div>");
        if !thumbnail.is_empty() {
            out.push_str("<div class=\"kg-bookmark-thumbnail\"><img onerror=\"this.style.display = 'none'\" alt=\"\" src=\"");
            escape_html_attr(thumbnail, out);
            out.push_str("\"></div>");
        }
        out.push_str("</a>");
        if !caption.is_empty() {
            out.push_str("<figcaption>");
            normalize_linkedom_html(caption, out);
            out.push_str("</figcaption>");
        }
        out.push_str("</figure>");
    });
}

pub fn render_button_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut url = "";
    let mut alignment = "center";
    let mut text = "Button Title";
    let mut visibility = None;
    for (k, v) in obj.iter() {
        match k {
            "buttonUrl" => url = v.as_str().unwrap_or(""),
            "alignment" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() {
                        alignment = s;
                    }
                }
            }
            "buttonText" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() {
                        text = s;
                    }
                }
            }
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    if url.trim().is_empty() {
        return;
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        out.push_str("<div class=\"kg-card kg-button-card");
        if !alignment.is_empty() {
            out.push_str(" kg-align-");
            escape_html_attr(alignment, out);
        }
        out.push_str("\"><a class=\"kg-btn kg-btn-accent\" href=\"");
        escape_html_attr(url, out);
        out.push_str("\">");
        escape_html_text(text, out);
        out.push_str("</a></div>");
    });
}

pub fn render_callout_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut raw_bg = "blue";
    let mut emoji = "💡";
    let mut text = "";
    let mut visibility = None;
    for (k, v) in obj.iter() {
        match k {
            "backgroundColor" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() {
                        raw_bg = s;
                    }
                }
            }
            "calloutEmoji" => {
                if !v.is_null() {
                    emoji = v.as_str().unwrap_or("");
                }
            }
            "calloutText" => text = v.as_str().unwrap_or(""),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        let bg = if is_alnum_dash(raw_bg) { raw_bg } else { "white" };
        out.push_str("<div class=\"kg-card kg-callout-card kg-callout-card-");
        escape_html_attr(bg, out);
        out.push_str("\">");
        if !emoji.is_empty() {
            out.push_str("<div class=\"kg-callout-emoji\">");
            escape_html_text(emoji, out);
            out.push_str("</div>");
        }
        out.push_str("<div class=\"kg-callout-text\">");
        clean_dom_callout(text, out);
        out.push_str("</div></div>");
    });
}

pub fn render_cta_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut layout = "minimal";
    let mut alignment = "left";
    let mut text_value = "";
    let mut show_button = true;
    let mut show_dividers = true;
    let mut button_text = "Learn more";
    let mut button_url = "";
    let mut raw_btn_color = "#000000";
    let mut raw_btn_text_color = "#ffffff";
    let mut has_sponsor = true;
    let mut raw_sponsor = "<p><span style=\"white-space: pre-wrap;\">SPONSORED</span></p>";
    let mut raw_bg = "grey";
    let mut link_color = "text";
    let mut image_url = "";
    let mut img_w: Option<JsonRef<'_, '_>> = None;
    let mut img_h: Option<JsonRef<'_, '_>> = None;
    let mut visibility: Option<JsonRef<'_, '_>> = None;

    for (k, v) in obj.iter() {
        match k {
            "layout" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { layout = s; }
                }
            }
            "alignment" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { alignment = s; }
                }
            }
            "textValue" => text_value = v.as_str().unwrap_or(""),
            "showButton" => {
                if !v.is_null() { show_button = v.as_bool().unwrap_or(true); }
            }
            "showDividers" => {
                if !v.is_null() { show_dividers = v.as_bool().unwrap_or(true); }
            }
            "buttonText" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { button_text = s; }
                }
            }
            "buttonUrl" => button_url = v.as_str().unwrap_or(""),
            "buttonColor" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { raw_btn_color = s; }
                }
            }
            "buttonTextColor" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { raw_btn_text_color = s; }
                }
            }
            "hasSponsorLabel" => {
                if !v.is_null() { has_sponsor = v.as_bool().unwrap_or(true); }
            }
            "sponsorLabel" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { raw_sponsor = s; }
                }
            }
            "backgroundColor" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { raw_bg = s; }
                }
            }
            "linkColor" => {
                if let Some(s) = v.as_str() {
                    if !s.is_empty() { link_color = s; }
                }
            }
            "imageUrl" => image_url = v.as_str().unwrap_or(""),
            "imageWidth" => {
                if !v.is_null() { img_w = Some(v); }
            }
            "imageHeight" => {
                if !v.is_null() { img_h = Some(v); }
            }
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }

    render_with_visibility_opt(visibility, false, out, |out| {
        let btn_color = if is_cta_color(raw_btn_color) { raw_btn_color } else { "accent" };
        let btn_text_color = sanitize_color(Some(raw_btn_text_color), "");
        let bg = if is_cta_color(raw_bg) { raw_bg } else { "white" };
        let has_btn = show_button && !button_url.is_empty() && !button_text.is_empty();
        let sponsor_clean = if has_sponsor {
            clean_basic_html(raw_sponsor, true)
        } else {
            String::new()
        };

        // Stream classes directly without intermediate `bg_cls`/`layout_cls` String allocations!
        out.push_str("<div class=\"kg-card kg-cta-card kg-cta-bg-");
        out.push_str(bg);
        out.push_str(" kg-cta-");
        let layout_dec = decode_html_strict(layout);
        let mut first_part = true;
        for part in layout_dec.trim().split_ascii_whitespace() {
            if !first_part {
                out.push(' ');
            }
            first_part = false;
            out.push_str(part);
        }
        if !show_dividers {
            out.push_str(" kg-cta-no-dividers");
        }
        if !image_url.is_empty() {
            out.push_str(" kg-cta-has-img");
        }
        if link_color == "accent" {
            out.push_str(" kg-cta-link-accent");
        }
        if alignment == "center" {
            out.push_str(" kg-cta-centered");
        }
        out.push_str("\" data-layout=\"");
        escape_attr_decoded(layout, out);
        out.push_str("\">\n            ");

        if has_sponsor {
            out.push_str("\n                <div class=\"kg-cta-sponsor-label-wrapper\">\n                    <div class=\"kg-cta-sponsor-label\">\n                        ");
            out.push_str(&sponsor_clean);
            out.push_str("\n                    </div>\n                </div>\n            ");
        }
        out.push_str("\n            <div class=\"kg-cta-content\">\n                ");
        if !image_url.is_empty() {
            out.push_str("\n                    <div class=\"kg-cta-image-container\">\n                        ");
            if has_btn {
                out.push_str("<a href=\"");
                escape_attr_decoded(button_url, out);
                out.push_str("\">");
            }
            out.push_str("<img src=\"");
            escape_attr_decoded(image_url, out);
            out.push_str("\" alt=\"CTA Image\"");
            if let (Some(w), Some(h)) = (img_w, img_h) {
                let wf = json_as_f64_or(Some(w), 0.0);
                let hf = json_as_f64_or(Some(h), 0.0);
                if wf != 0.0 && hf != 0.0 {
                    out.push_str(" data-image-dimensions=\"");
                    push_json_str_or_num(Some(w), "", out);
                    out.push('x');
                    push_json_str_or_num(Some(h), "", out);
                    out.push('"');
                }
            }
            out.push('>');
            if has_btn {
                out.push_str("</a>");
            }
            out.push_str("\n                    </div>\n                ");
        }
        out.push_str("\n                ");
        if !text_value.is_empty() || show_button {
            out.push_str("\n                    <div class=\"kg-cta-content-inner\">\n                    ");
            if !text_value.is_empty() {
                out.push_str("\n                        <div class=\"kg-cta-text\">\n                            ");
                normalize_linkedom_html(text_value, out);
                out.push_str("\n                        </div>\n                    ");
            }
            out.push_str("\n                    ");
            if has_btn {
                out.push_str("\n                        <a href=\"");
                escape_attr_decoded(button_url, out);
                out.push_str("\" class=\"kg-cta-button");
                if btn_color == "accent" {
                    out.push_str(" kg-style-accent");
                }
                out.push_str("\" style=\"");
                if btn_color != "accent" {
                    out.push_str("background-color: ");
                    out.push_str(btn_color);
                    out.push_str("; ");
                }
                out.push_str("color: ");
                out.push_str(btn_text_color);
                out.push_str(";\">\n                            ");
                escape_text_decoded(button_text, out);
                out.push_str("\n                        </a>\n                        ");
            }
            out.push_str("\n                    </div>\n                ");
        }
        out.push_str("\n            </div>\n        </div>");
    });
}

pub fn render_embed_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut url = "";
    let mut html = "";
    let mut embed_type = "";
    let mut caption = "";
    for (k, v) in obj.iter() {
        match k {
            "url" => url = v.as_str().unwrap_or(""),
            "html" => html = v.as_str().unwrap_or(""),
            "embedType" => embed_type = v.as_str().unwrap_or(""),
            "caption" => caption = v.as_str().unwrap_or(""),
            _ => {}
        }
    }
    if url.is_empty() && html.is_empty() {
        return;
    }
    out.push_str("<figure class=\"kg-card kg-embed-card");
    if !caption.is_empty() {
        out.push_str(" kg-card-hascaption");
    }
    out.push_str("\">");
    if embed_type == "twitter" {
        normalize_linkedom_html(html.trim(), out);
    } else {
        normalize_linkedom_html(html, out);
    }
    if !caption.is_empty() {
        out.push_str("<figcaption>");
        normalize_linkedom_html(caption, out);
        out.push_str("</figcaption>");
    }
    out.push_str("</figure>");
}

pub fn render_file_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut src = "";
    let mut title = "";
    let mut caption = "";
    let mut name = "";
    let mut file_size: Option<JsonRef<'_, '_>> = None;
    let mut visibility: Option<JsonRef<'_, '_>> = None;
    for (k, v) in obj.iter() {
        match k {
            "src" => src = v.as_str().unwrap_or(""),
            "fileTitle" => title = v.as_str().unwrap_or(""),
            "fileCaption" => caption = v.as_str().unwrap_or(""),
            "fileName" => name = v.as_str().unwrap_or(""),
            "fileSize" => file_size = Some(v),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    if src.trim().is_empty() {
        return;
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        let size = json_as_f64_or(file_size, 0.0);

        out.push_str("<div class=\"kg-card kg-file-card\"><a download=\"\" title=\"Download\" href=\"");
        escape_html_attr(src, out);
        out.push_str("\" class=\"kg-file-card-container\"><div class=\"kg-file-card-contents\"><div class=\"kg-file-card-title\">");
        escape_html_text(title, out);
        out.push_str("</div><div class=\"kg-file-card-caption\">");
        escape_html_text(caption, out);
        out.push_str("</div><div class=\"kg-file-card-metadata\"><div class=\"kg-file-card-filename\">");
        escape_html_text(name, out);
        out.push_str("</div><div class=\"kg-file-card-filesize\">");
        push_bytes_to_size(size, out);
        out.push_str("</div></div></div><div class=\"kg-file-card-icon\"><svg viewBox=\"0 0 24 24\"><defs><style>.a{fill:none;stroke:currentColor;stroke-linecap:round;stroke-linejoin:round;stroke-width:1.5px;}</style></defs><title>download-circle</title><polyline points=\"8.25 14.25 12 18 15.75 14.25\" class=\"a\" /><line y2=\"18\" x2=\"12\" y1=\"6.75\" x1=\"12\" class=\"a\" /><circle r=\"11.25\" cy=\"12\" cx=\"12\" class=\"a\" /></svg></div></a></div>");
    });
}

fn has_non_empty_subheader_v1(s: &str) -> bool {
    let mut trimmed = s;
    loop {
        let before = trimmed;
        if let Some(prefix) = trimmed.strip_suffix('>') {
            // strip trailing `<br\s*/?>`
            if let Some(lt) = prefix.rfind('<') {
                let tag = prefix[lt + 1..].trim_end_matches('/');
                let tag_trim = tag.trim();
                if tag_trim.eq_ignore_ascii_case("br") {
                    trimmed = &prefix[..lt];
                    continue;
                }
            }
        }
        if trimmed == before {
            break;
        }
    }
    !trimmed.trim().is_empty()
}

pub fn render_header_card(node: JsonRef<'_, '_>, site_url: &str, out: &mut String) {
    let version = node.get("version").and_then(|v| v.as_i64()).unwrap_or(1);
    if version == 2 {
        render_header_v2(node, site_url, out);
    } else {
        render_header_v1(node, out);
    }
}

fn render_header_v1(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut header = "";
    let mut subheader = "";
    let mut btn_enabled = false;
    let mut btn_url = "";
    let mut btn_text = "";
    let mut size = "small";
    let mut style = "dark";
    let mut bg_src = "";
    let mut visibility = None;
    for (k, v) in obj.iter() {
        match k {
            "header" => header = v.as_str().unwrap_or(""),
            "subheader" => subheader = v.as_str().unwrap_or(""),
            "buttonEnabled" => {
                if !v.is_null() { btn_enabled = v.as_bool().unwrap_or(false); }
            }
            "buttonUrl" => btn_url = v.as_str().unwrap_or(""),
            "buttonText" => btn_text = v.as_str().unwrap_or(""),
            "size" => {
                if let Some(s) = v.as_str() { if !s.is_empty() { size = s; } }
            }
            "style" => {
                if let Some(s) = v.as_str() { if !s.is_empty() { style = s; } }
            }
            "backgroundImageSrc" => bg_src = v.as_str().unwrap_or(""),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    if header.is_empty() && subheader.is_empty() && (!btn_enabled || btn_url.is_empty() || btn_text.is_empty()) {
        return;
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        let has_btn = btn_enabled && !btn_url.is_empty() && !btn_text.is_empty();
        let has_sub = !subheader.is_empty() && has_non_empty_subheader_v1(subheader);

        out.push_str("<div class=\"kg-card kg-header-card kg-width-full kg-size-");
        escape_attr_decoded(size, out);
        out.push_str(" kg-style-");
        escape_attr_decoded(style, out);
        out.push_str("\" data-kg-background-image=\"");
        escape_attr_decoded(bg_src, out);
        out.push('"');
        if style == "image" {
            out.push_str(" style=\"background-image: ");
            kg_css_url(bg_src, out);
            out.push('"');
        }
        out.push('>');

        let mut slug = String::new();
        if !header.is_empty() {
            node_slugify(header, &mut slug);
            out.push_str("<h2 class=\"kg-header-card-header\" id=\"");
            escape_html_attr(&slug, out);
            out.push_str("\">");
            append_header_v1_inner(header, out);
            out.push_str("</h2>");
        }
        if has_sub {
            node_slugify(subheader, &mut slug);
            out.push_str("<h3 class=\"kg-header-card-subheader\" id=\"");
            escape_html_attr(&slug, out);
            out.push_str("\">");
            append_header_v1_inner(subheader, out);
            out.push_str("</h3>");
        }
        if has_btn {
            out.push_str("<a class=\"kg-header-card-button\" href=\"");
            escape_attr_decoded(btn_url, out);
            out.push_str("\"> ");
            escape_text_decoded(btn_text, out);
            out.push_str(" </a>");
        }
        out.push_str("</div>");
    });
}

fn render_header_v2(node: JsonRef<'_, '_>, site_url: &str, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut alignment = "center";
    let mut btn_text = "";
    let mut btn_enabled = false;
    let mut btn_url = "";
    let mut header = "";
    let mut subheader = "";
    let mut bg_img = "";
    let mut bg_img_w: Option<u64> = None;
    let mut bg_size = "cover";
    let mut raw_bg_color = "#000000";
    let mut raw_btn_color = "#ffffff";
    let mut layout = "full";
    let mut raw_text_color = "#FFFFFF";
    let mut raw_btn_text_color = "#000000";
    let mut swapped = false;
    let mut visibility = None;

    for (k, v) in obj.iter() {
        match k {
            "alignment" => { if let Some(s) = v.as_str() { if !s.is_empty() { alignment = s; } } }
            "buttonText" => btn_text = v.as_str().unwrap_or(""),
            "buttonEnabled" => { if !v.is_null() { btn_enabled = v.as_bool().unwrap_or(false); } }
            "buttonUrl" => btn_url = v.as_str().unwrap_or(""),
            "header" => header = v.as_str().unwrap_or(""),
            "subheader" => subheader = v.as_str().unwrap_or(""),
            "backgroundImageSrc" => bg_img = v.as_str().unwrap_or(""),
            "backgroundImageWidth" => bg_img_w = v.as_u64().filter(|&w| w > 0),
            "backgroundSize" => { if let Some(s) = v.as_str() { if !s.is_empty() { bg_size = s; } } }
            "backgroundColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { raw_bg_color = s; } } }
            "buttonColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { raw_btn_color = s; } } }
            "layout" => { if let Some(s) = v.as_str() { if !s.is_empty() { layout = s; } } }
            "textColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { raw_text_color = s; } } }
            "buttonTextColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { raw_btn_text_color = s; } } }
            "swapped" => { if !v.is_null() { swapped = v.as_bool().unwrap_or(false); } }
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }

    render_with_visibility_opt(visibility, false, out, |out| {
        let bg_color = sanitize_color(Some(raw_bg_color), "");
        let btn_color = sanitize_color(Some(raw_btn_color), "");
        let text_color = sanitize_color(Some(raw_text_color), "");
        let btn_text_color = sanitize_color(Some(raw_btn_text_color), "");

        let write_img = |out: &mut String| {
            if !bg_img.is_empty() {
                let (ss_kind, ss_avail, ss_len) = compute_srcset_plan(bg_img, bg_img_w, site_url);
                out.push_str("\n            <picture><img class=\"kg-header-card-image\" src=\"");
                escape_attr_decoded(bg_img, out);
                out.push('"');
                if ss_len > 0 {
                    out.push_str(" srcset=\"");
                    write_srcset_attr(bg_img, bg_img_w.unwrap_or(0), ss_kind, &ss_avail[..ss_len], true, out);
                    out.push('"');
                }
                out.push_str(" loading=\"lazy\" alt=\"\"></picture>\n        ");
            }
        };

        out.push_str("<div class=\"kg-card kg-header-card kg-v2");
        if !layout.is_empty() && layout != "split" {
            out.push_str(" kg-width-");
            escape_attr_decoded(layout, out);
        }
        if layout == "split" {
            out.push_str(" kg-layout-split kg-width-full");
            if swapped {
                out.push_str(" kg-swapped");
            }
        }
        if layout == "full" || (layout == "split" && bg_size == "contain") {
            out.push_str(" kg-content-wide");
        }
        if bg_color == "accent" {
            out.push_str(" kg-style-accent");
        }
        out.push('"');
        if bg_color != "accent" && (bg_img.is_empty() || layout == "split") {
            out.push_str(" style=\"background-color: ");
            out.push_str(bg_color);
            out.push_str(";\"");
        }
        out.push_str(" data-background-color=\"");
        out.push_str(bg_color);
        out.push_str("\">\n            ");
        if layout != "split" {
            write_img(out);
        }
        out.push_str("\n            <div class=\"kg-header-card-content\">\n                ");
        if layout == "split" {
            write_img(out);
        }
        out.push_str("\n                <div class=\"kg-header-card-text");
        if alignment == "center" {
            out.push_str(" kg-align-center");
        }
        out.push_str("\">\n                    ");
        let mut slug = String::new();
        if !header.is_empty() {
            node_slugify(header, &mut slug);
            out.push_str("<h2 id=\"");
            escape_html_attr(&slug, out);
            out.push_str("\" class=\"kg-header-card-heading\" style=\"color: ");
            out.push_str(text_color);
            out.push_str(";\" data-text-color=\"");
            out.push_str(text_color);
            out.push_str("\">");
            normalize_linkedom_html(header, out);
            out.push_str("</h2>");
        }
        out.push_str("\n                    ");
        if !subheader.is_empty() {
            node_slugify(subheader, &mut slug);
            out.push_str("<p id=\"");
            escape_html_attr(&slug, out);
            out.push_str("\" class=\"kg-header-card-subheading\" style=\"color: ");
            out.push_str(text_color);
            out.push_str(";\" data-text-color=\"");
            out.push_str(text_color);
            out.push_str("\">");
            normalize_linkedom_html(subheader, out);
            out.push_str("</p>");
        }
        out.push_str("\n                    ");
        if btn_enabled && !btn_url.trim().is_empty() {
            out.push_str("<a href=\"");
            escape_attr_decoded(btn_url, out);
            out.push_str("\" class=\"kg-header-card-button");
            if btn_color == "accent" {
                out.push_str(" kg-style-accent");
            }
            out.push_str("\" style=\"");
            if btn_color != "accent" {
                out.push_str("background-color: ");
                out.push_str(btn_color);
                out.push(';');
            }
            out.push_str("color: ");
            out.push_str(btn_text_color);
            out.push_str(";\" data-button-color=\"");
            out.push_str(btn_color);
            out.push_str("\" data-button-text-color=\"");
            out.push_str(btn_text_color);
            out.push_str("\">");
            escape_text_decoded(btn_text, out);
            out.push_str("</a>");
        }
        out.push_str("\n                </div>\n            </div>\n        </div>");
    });
}

pub fn render_product_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut img_src = "";
    let mut img_w: Option<JsonRef<'_, '_>> = None;
    let mut img_h: Option<JsonRef<'_, '_>> = None;
    let mut img_alt = "";
    let mut title = "";
    let mut desc = "";
    let mut rating_enabled = false;
    let mut star_rating_val: Option<JsonRef<'_, '_>> = None;
    let mut btn_enabled = false;
    let mut btn_text = "";
    let mut btn_url = "";
    let mut visibility = None;
    for (k, v) in obj.iter() {
        match k {
            "productImageSrc" => img_src = v.as_str().unwrap_or(""),
            "productImageWidth" => { if !v.is_null() { img_w = Some(v); } }
            "productImageHeight" => { if !v.is_null() { img_h = Some(v); } }
            "productImageAlt" => img_alt = v.as_str().unwrap_or(""),
            "productTitle" => title = v.as_str().unwrap_or(""),
            "productDescription" => desc = v.as_str().unwrap_or(""),
            "productRatingEnabled" => { if !v.is_null() { rating_enabled = v.as_bool().unwrap_or(false); } }
            "productStarRating" => star_rating_val = Some(v),
            "productButtonEnabled" => { if !v.is_null() { btn_enabled = v.as_bool().unwrap_or(false); } }
            "productButton" => btn_text = v.as_str().unwrap_or(""),
            "productUrl" => btn_url = v.as_str().unwrap_or(""),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    let star_rating_raw = match star_rating_val {
        None => 5.0,
        Some(v) => json_as_f64_or(Some(v), 0.0),
    };
    let star_rating = (star_rating_raw.floor() as i64).clamp(0, 5);
    let is_btn_filled = btn_enabled && !btn_url.is_empty() && !btn_text.is_empty();
    if title.is_empty() && desc.is_empty() && !is_btn_filled && img_src.is_empty() && !rating_enabled {
        return;
    }

    const STAR_SVG: &str = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\"><path d=\"M12.729,1.2l3.346,6.629,6.44.638a.805.805,0,0,1,.5,1.374l-5.3,5.253,1.965,7.138a.813.813,0,0,1-1.151.935L12,19.934,5.48,23.163a.813.813,0,0,1-1.151-.935L6.294,15.09.99,9.837a.805.805,0,0,1,.5-1.374l6.44-.638L11.271,1.2A.819.819,0,0,1,12.729,1.2Z\" /></svg>";

    render_with_visibility_opt(visibility, false, out, |out| {
        out.push_str("<div class=\"kg-card kg-product-card\">\n            <div class=\"kg-product-card-container\">\n                ");
        if !img_src.is_empty() {
            out.push_str("<img src=\"");
            escape_attr_decoded(img_src, out);
            out.push('"');
            if let Some(w) = img_w {
                if json_as_f64_or(Some(w), 0.0) != 0.0 {
                    out.push_str(" width=\"");
                    push_json_str_or_num(Some(w), "", out);
                    out.push('"');
                }
            }
            if let Some(h) = img_h {
                if json_as_f64_or(Some(h), 0.0) != 0.0 {
                    out.push_str(" height=\"");
                    push_json_str_or_num(Some(h), "", out);
                    out.push('"');
                }
            }
            out.push_str(" alt=\"");
            escape_html_attr(img_alt, out);
            out.push_str("\" class=\"kg-product-card-image\" loading=\"lazy\">");
        }
        out.push_str("\n                <div class=\"kg-product-card-title-container\">\n                    <h4 class=\"kg-product-card-title\">");
        normalize_linkedom_html(title, out);
        out.push_str("</h4>\n                </div>\n                ");
        if rating_enabled {
            out.push_str("\n                    <div class=\"kg-product-card-rating\">\n                        ");
            for i in 1..=5 {
                out.push_str("<span class=\"");
                if star_rating >= i {
                    out.push_str("kg-product-card-rating-active kg-product-card-rating-star");
                } else {
                    out.push_str("kg-product-card-rating-star");
                }
                out.push_str("\">");
                out.push_str(STAR_SVG);
                out.push_str("</span>");
                if i < 5 {
                    out.push_str("\n                        ");
                }
            }
            out.push_str("\n                    </div>\n                ");
        }
        out.push_str("\n\n                <div class=\"kg-product-card-description\">");
        normalize_linkedom_html(desc, out);
        out.push_str("</div>\n                ");
        if btn_enabled {
            out.push_str("\n                    <a href=\"");
            escape_attr_decoded(btn_url, out);
            out.push_str("\" class=\"kg-product-card-button kg-product-card-btn-accent\" target=\"_blank\" rel=\"noopener noreferrer\"><span>");
            escape_text_decoded(btn_text, out);
            out.push_str("</span></a>\n                ");
        }
        out.push_str("\n            </div>\n        </div>");
    });
}

pub fn render_signup_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut alignment = "left";
    let mut raw_bg_color = "#F0F0F0";
    let mut bg_img = "";
    let mut bg_size = "cover";
    let mut layout = "wide";
    let mut text_color_prop = "#000000";
    let mut raw_btn_color = "accent";
    let mut raw_btn_text_color = "#FFFFFF";
    let mut btn_text = "Subscribe";
    let mut disclaimer = "";
    let mut header = "";
    let mut subheader = "";
    let mut success_msg = "Email sent! Check your inbox to complete your signup.";
    let mut swapped = false;
    let mut labels_opt = None;

    for (k, v) in obj.iter() {
        match k {
            "alignment" => { if let Some(s) = v.as_str() { if !s.is_empty() { alignment = s; } } }
            "backgroundColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { raw_bg_color = s; } } }
            "backgroundImageSrc" => bg_img = v.as_str().unwrap_or(""),
            "backgroundSize" => { if let Some(s) = v.as_str() { if !s.is_empty() { bg_size = s; } } }
            "layout" => { if let Some(s) = v.as_str() { if !s.is_empty() { layout = s; } } }
            "textColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { text_color_prop = s; } } }
            "buttonColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { raw_btn_color = s; } } }
            "buttonTextColor" => { if let Some(s) = v.as_str() { if !s.is_empty() { raw_btn_text_color = s; } } }
            "buttonText" => { if let Some(s) = v.as_str() { if !s.is_empty() { btn_text = s; } } }
            "disclaimer" => disclaimer = v.as_str().unwrap_or(""),
            "header" => header = v.as_str().unwrap_or(""),
            "subheader" => subheader = v.as_str().unwrap_or(""),
            "successMessage" => { if let Some(s) = v.as_str() { if !s.is_empty() { success_msg = s; } } }
            "swapped" => { if !v.is_null() { swapped = v.as_bool().unwrap_or(false); } }
            "labels" => labels_opt = v.as_array(),
            _ => {}
        }
    }

    let raw_text_color = if raw_bg_color == "transparent" && (layout == "split" || bg_img.is_empty()) {
        ""
    } else {
        text_color_prop
    };
    let bg_color = sanitize_color(Some(raw_bg_color), "");
    let btn_color = sanitize_color(Some(raw_btn_color), "accent");
    let btn_text_color = sanitize_color(Some(raw_btn_text_color), "");
    let text_color = sanitize_color(Some(raw_text_color), "");

    let write_img = |out: &mut String| {
        if !bg_img.is_empty() {
            out.push_str("\n        <picture><img class=\"kg-signup-card-image\" src=\"");
            escape_attr_decoded(bg_img, out);
            out.push_str("\" alt=\"\"></picture>\n    ");
        }
    };

    out.push_str("<div class=\"kg-card kg-signup-card");
    if !layout.is_empty() && layout != "split" {
        out.push_str(" kg-width-");
        escape_attr_decoded(layout, out);
    }
    if layout == "split" {
        out.push_str(" kg-layout-split kg-width-full");
        if swapped {
            out.push_str(" kg-swapped");
        }
    }
    if layout == "full" || (layout == "split" && bg_size == "contain") {
        out.push_str(" kg-content-wide");
    }
    if (layout == "split" && bg_color == "accent")
        || (layout != "split" && bg_img.is_empty() && bg_color == "accent")
    {
        out.push_str(" kg-style-accent");
    }
    out.push_str("\" data-lexical-signup-form=\"\" style=\"");
    if bg_color != "accent" && (bg_img.is_empty() || layout == "split") {
        out.push_str("background-color: ");
        out.push_str(bg_color);
    }
    out.push_str("; display: none;\">\n            ");
    if layout != "split" {
        write_img(out);
    }
    out.push_str("\n            <div class=\"kg-signup-card-content\">\n                ");
    if layout == "split" {
        write_img(out);
    }
    out.push_str("\n                <div class=\"kg-signup-card-text");
    if alignment == "center" {
        out.push_str(" kg-align-center");
    }
    out.push_str("\">\n                    ");
    if !header.is_empty() {
        out.push_str("<h2 class=\"kg-signup-card-heading\"");
        if !text_color.is_empty() {
            out.push_str(" style=\"color: ");
            out.push_str(text_color);
            out.push_str(";\"");
        }
        out.push('>');
        normalize_linkedom_html(header, out);
        out.push_str("</h2>");
    }
    out.push_str("\n                    ");
    if !subheader.is_empty() {
        out.push_str("<p class=\"kg-signup-card-subheading\"");
        if !text_color.is_empty() {
            out.push_str(" style=\"color: ");
            out.push_str(text_color);
            out.push_str(";\"");
        }
        out.push('>');
        normalize_linkedom_html(subheader, out);
        out.push_str("</p>");
    }
    out.push_str("\n                    \n        <form class=\"kg-signup-card-form\" data-members-form=\"signup\">\n            ");
    if let Some(labels) = labels_opt {
        for (idx, lbl) in labels.iter().enumerate() {
            if idx > 0 {
                out.push('\n');
            }
            out.push_str("<input data-members-label=\"\" type=\"hidden\" value=\"");
            if let Some(ls) = lbl.as_str() {
                escape_html_attr(ls, out);
            }
            out.push_str("\">");
        }
    }
    out.push_str("\n            <div class=\"kg-signup-card-fields\">\n                <input class=\"kg-signup-card-input\" id=\"email\" data-members-email=\"\" type=\"email\" required=\"true\" placeholder=\"jamie@example.com\">\n                <button class=\"kg-signup-card-button");
    if btn_color == "accent" {
        out.push_str(" kg-style-accent");
    }
    out.push_str("\" style=\"");
    if btn_color != "accent" {
        out.push_str("background-color: ");
        out.push_str(btn_color);
        out.push(';');
    }
    out.push_str("color: ");
    out.push_str(btn_text_color);
    out.push_str(";\" type=\"submit\">\n                    <span class=\"kg-signup-card-button-default\">");
    escape_text_decoded(btn_text, out);
    out.push_str("</span>\n                    <span class=\"kg-signup-card-button-loading\"><svg xmlns=\"http://www.w3.org/2000/svg\" height=\"24\" width=\"24\" viewBox=\"0 0 24 24\">\n        <g stroke-linecap=\"round\" stroke-width=\"2\" fill=\"currentColor\" stroke=\"none\" stroke-linejoin=\"round\" class=\"nc-icon-wrapper\">\n            <g class=\"nc-loop-dots-4-24-icon-o\">\n                <circle cx=\"4\" cy=\"12\" r=\"3\" />\n                <circle cx=\"12\" cy=\"12\" r=\"3\" />\n                <circle cx=\"20\" cy=\"12\" r=\"3\" />\n            </g>\n            <style data-cap=\"butt\">\n                .nc-loop-dots-4-24-icon-o{--animation-duration:0.8s}\n                .nc-loop-dots-4-24-icon-o *{opacity:.4;transform:scale(.75);animation:nc-loop-dots-4-anim var(--animation-duration) infinite}\n                .nc-loop-dots-4-24-icon-o :nth-child(1){transform-origin:4px 12px;animation-delay:-.3s;animation-delay:calc(var(--animation-duration)/-2.666)}\n                .nc-loop-dots-4-24-icon-o :nth-child(2){transform-origin:12px 12px;animation-delay:-.15s;animation-delay:calc(var(--animation-duration)/-5.333)}\n                .nc-loop-dots-4-24-icon-o :nth-child(3){transform-origin:20px 12px}\n                @keyframes nc-loop-dots-4-anim{0%,100%{opacity:.4;transform:scale(.75)}50%{opacity:1;transform:scale(1)}}\n            </style>\n        </g>\n    </svg></span>\n                </button>\n            </div>\n            <div class=\"kg-signup-card-success\"");
    if !text_color.is_empty() {
        out.push_str(" style=\"color: ");
        out.push_str(text_color);
        out.push_str(";\"");
    }
    out.push_str(">\n                ");
    escape_text_decoded(success_msg, out);
    out.push_str("\n            </div>\n            <div class=\"kg-signup-card-error\"");
    if !text_color.is_empty() {
        out.push_str(" style=\"color: ");
        out.push_str(text_color);
        out.push_str(";\"");
    }
    out.push_str(" data-members-error=\"\"></div>\n        </form>\n        \n                    ");
    if !disclaimer.is_empty() {
        out.push_str("<p class=\"kg-signup-card-disclaimer\"");
        if !text_color.is_empty() {
            out.push_str(" style=\"color: ");
            out.push_str(text_color);
            out.push_str(";\"");
        }
        out.push('>');
        normalize_linkedom_html(disclaimer, out);
        out.push_str("</p>");
    }
    out.push_str("\n                </div>\n            </div>\n        </div>");
}

pub fn render_toggle_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut heading = "";
    let mut content = "";
    let mut visibility = None;
    for (k, v) in obj.iter() {
        match k {
            "heading" => heading = v.as_str().unwrap_or(""),
            "content" => content = v.as_str().unwrap_or(""),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        out.push_str("<div class=\"kg-card kg-toggle-card\" data-kg-toggle-state=\"close\">\n            <div class=\"kg-toggle-heading\">\n                <h4 class=\"kg-toggle-heading-text\">");
        normalize_linkedom_html(heading, out);
        out.push_str("</h4>\n                <button class=\"kg-toggle-card-icon\" aria-label=\"Expand toggle to read content\">\n                    <svg id=\"Regular\" xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\n                        <path class=\"cls-1\" d=\"M23.25,7.311,12.53,18.03a.749.749,0,0,1-1.06,0L.75,7.311\" />\n                    </svg>\n                </button>\n            </div>\n            <div class=\"kg-toggle-content\">");
        normalize_linkedom_html(content, out);
        out.push_str("</div>\n        </div>");
    });
}

const TRANSISTOR_SCRIPT: &str = r#"<script>(function initTransistorEmbed() {
        const script = document.currentScript;
        if (!script) {
            return;
        }

        // The card's figure wrapper is not part of the published HTML, so
        // several cards can share a parent. Each script only owns the iframe
        // rendered directly before it.
        const el = script.previousElementSibling;
        if (!el || !el.matches('iframe[data-src]')) {
            return;
        }

        // Set src with background color detection
        const baseSrc = el.getAttribute('data-src');

        // Colours are resolved from computed styles only. Reading canvas
        // pixels back is unreliable: anti-fingerprinting browsers randomise
        // getImageData, which sent a different colour on every page load.
        function toChannels(match, max) {
            const [r, g, b] = match.slice(1, 4).map(c => Math.round(Math.min(Math.max(Number(c) / max, 0), 1) * 255));
            const a = match[4] === undefined ? 1 : Number(match[4]);
            return [r, g, b, a].every(Number.isFinite) ? {r, g, b, a} : null;
        }

        function parseRgb(color) {
            const match = color.match(/^rgba?\(([^,]+), ([^,]+), ([^,]+?)(?:, ([^,]+))?\)$/);
            return match ? toChannels(match, 255) : null;
        }

        function parseSrgb(color) {
            const match = color.match(/^color\(srgb (\S+) (\S+) (\S+?)(?: \/ (\S+))?\)$/);
            return match ? toChannels(match, 1) : null;
        }

        // Computed styles keep modern colour spaces such as oklch() as
        // authored, so let CSS convert them to sRGB via color-mix().
        function convertToSrgb(color) {
            const probe = document.createElement('span');
            probe.hidden = true;
            probe.style.setProperty('background-color', 'color-mix(in srgb, ' + color + ' 100%, transparent)', 'important');
            script.parentElement.appendChild(probe);
            const converted = window.getComputedStyle(probe).backgroundColor;
            probe.remove();
            return parseSrgb(converted);
        }

        function findBackground() {
            for (let node = el.parentElement; node; node = node.parentElement) {
                const bg = window.getComputedStyle(node).backgroundColor;
                if (bg === 'transparent') {
                    // Older engines serialise transparent backgrounds as the keyword
                    continue;
                }
                const color = parseRgb(bg) || parseSrgb(bg) || convertToSrgb(bg);
                if (!color) {
                    // Unknown format: let Transistor fall back to its default
                    return null;
                }
                if (color.a > 0) {
                    return color;
                }
            }
            return null;
        }

        const background = findBackground();
        if (background) {
            const hex = [background.r, background.g, background.b].map(c => c.toString(16).padStart(2, '0')).join('');
            const u = new URL(baseSrc);
            u.searchParams.set('background', hex);
            el.src = u.toString();
        } else {
            el.src = baseSrc;
        }

        // Listen for resize messages from the Transistor iframe
        window.addEventListener('message', (event) => {
            const isMessageFromValidSource = (
                event.source === el.contentWindow &&
                event.origin === 'https://partner.transistor.fm'
            );
            if (!isMessageFromValidSource) {
                return;
            }

            const isDataValid = (
                !!event.data &&
                typeof event.data === 'object' &&
                !Array.isArray(event.data) &&
                'type' in event.data &&
                event.data.type === 'resize' &&
                'height' in event.data &&
                typeof event.data.height === 'number' &&
                Number.isSafeInteger(event.data.height) &&
                event.data.height >= 1
            );
            if (!isDataValid) {
                return;
            }

            el.style.height = event.data.height + 'px';
        });
    })()</script>"#;

pub fn render_transistor_card(node: JsonRef<'_, '_>, out: &mut String) {
    render_with_visibility(node, true, out, |out| {
        out.push_str("<iframe data-kg-transistor-embed=\"\" data-src=\"https://partner.transistor.fm/ghost/embed/%7Buuid%7D\" title=\"Transistor podcasts\" seamless=\"\" scrolling=\"no\" frameborder=\"no\" height=\"370\" width=\"100%\"></iframe>");
        out.push_str(TRANSISTOR_SCRIPT);
        out.push_str("<noscript><iframe src=\"https://partner.transistor.fm/ghost/embed/%7Buuid%7D\" seamless=\"\" scrolling=\"no\" frameborder=\"no\" height=\"370\" width=\"100%\"></iframe></noscript>");
    });
}

pub fn render_video_card(node: JsonRef<'_, '_>, out: &mut String) {
    let Some(obj) = node.as_object() else {
        return;
    };
    let mut src = "";
    let mut card_width = "regular";
    let mut caption = "";
    let mut thumb_src = "";
    let mut custom_thumb = "";
    let mut w_val: Option<JsonRef<'_, '_>> = None;
    let mut h_val: Option<JsonRef<'_, '_>> = None;
    let mut loop_flag = false;
    let mut duration_val: Option<JsonRef<'_, '_>> = None;
    let mut visibility: Option<JsonRef<'_, '_>> = None;

    for (k, v) in obj.iter() {
        match k {
            "src" => src = v.as_str().unwrap_or(""),
            "cardWidth" => { if let Some(s) = v.as_str() { if !s.is_empty() { card_width = s; } } }
            "caption" => caption = v.as_str().unwrap_or(""),
            "thumbnailSrc" => thumb_src = v.as_str().unwrap_or(""),
            "customThumbnailSrc" => custom_thumb = v.as_str().unwrap_or(""),
            "width" => { if !v.is_null() { w_val = Some(v); } }
            "height" => { if !v.is_null() { h_val = Some(v); } }
            "loop" => { if !v.is_null() { loop_flag = v.as_bool().unwrap_or(false); } }
            "duration" => duration_val = Some(v),
            "visibility" => visibility = Some(v),
            _ => {}
        }
    }
    if src.trim().is_empty() {
        return;
    }
    render_with_visibility_opt(visibility, false, out, |out| {
        let effective_thumb = if !custom_thumb.is_empty() { custom_thumb } else { thumb_src };
        let w_num = json_as_f64_or(w_val, 0.0);
        let h_num = json_as_f64_or(h_val, 0.0);
        let duration = json_as_f64_or(duration_val, 0.0);

        out.push_str("<figure class=\"kg-card kg-video-card");
        if !card_width.is_empty() {
            out.push_str(" kg-width-");
            escape_attr_decoded(card_width, out);
        }
        if !caption.is_empty() {
            out.push_str(" kg-card-hascaption");
        }
        out.push_str("\" data-kg-thumbnail=\"");
        escape_attr_decoded(thumb_src, out);
        out.push_str("\" data-kg-custom-thumbnail=\"");
        escape_attr_decoded(custom_thumb, out);
        out.push_str("\">\n            <div class=\"kg-video-container\">\n                <video src=\"");
        escape_attr_decoded(src, out);
        out.push_str("\" poster=\"data:image/gif;base64,R0lGODlhAQABAIAAAAAAAP///yH5BAEAAAAALAAAAAABAAEAAAIBRAA7\" width=\"");
        push_json_str_or_num(w_val, "null", out);
        out.push_str("\" height=\"");
        push_json_str_or_num(h_val, "null", out);
        out.push('"');
        if loop_flag {
            out.push_str(" loop autoplay muted");
        }
        out.push_str(" playsinline preload=\"metadata\" style=\"aspect-ratio: ");
        if w_num > 0.0 && h_num > 0.0 {
            push_f64_compact(w_num, out);
            out.push_str(" / ");
            push_f64_compact(h_num, out);
        } else {
            out.push_str("16 / 9");
        }
        out.push_str("; background: transparent ");
        kg_css_url(effective_thumb, out);
        out.push_str(" 50% 50% / cover no-repeat;\"></video>\n                <div class=\"kg-video-overlay\">\n                    <button class=\"kg-video-large-play-icon\" aria-label=\"Play video\">\n                        <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\n                            <path d=\"");
        out.push_str(PLAY_ICON_PATH_D);
        out.push_str("\" />\n                        </svg>\n                    </button>\n                </div>\n                <div class=\"kg-video-player-container");
        if loop_flag {
            out.push_str(" kg-video-hide");
        }
        out.push_str("\">\n                    <div class=\"kg-video-player\">\n                        <button class=\"kg-video-play-icon\" aria-label=\"Play video\">\n                            <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\n                                <path d=\"");
        out.push_str(PLAY_ICON_PATH_D);
        out.push_str("\" />\n                            </svg>\n                        </button>\n                        <button class=\"kg-video-pause-icon kg-video-hide\" aria-label=\"Pause video\">\n                            <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\n                                <rect x=\"3\" y=\"1\" width=\"7\" height=\"22\" rx=\"1.5\" ry=\"1.5\" />\n                                <rect x=\"14\" y=\"1\" width=\"7\" height=\"22\" rx=\"1.5\" ry=\"1.5\" />\n                            </svg>\n                        </button>\n                        <span class=\"kg-video-current-time\">0:00</span>\n                        <div class=\"kg-video-time\">\n                            /<span class=\"kg-video-duration\">");
        push_formatted_duration(duration, out);
        out.push_str("</span>\n                        </div>\n                        <input type=\"range\" class=\"kg-video-seek-slider\" max=\"100\" value=\"0\">\n                        <button class=\"kg-video-playback-rate\" aria-label=\"Adjust playback speed\">1\u{00D7}</button>\n                        <button class=\"kg-video-unmute-icon\" aria-label=\"Unmute\">\n                            <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\n                                <path d=\"");
        out.push_str(UNMUTE_ICON_PATH_D);
        out.push_str("\" />\n                            </svg>\n                        </button>\n                        <button class=\"kg-video-mute-icon kg-video-hide\" aria-label=\"Mute\">\n                            <svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 24 24\">\n                                <path d=\"");
        out.push_str(MUTE_ICON_PATH_D);
        out.push_str("\" />\n                            </svg>\n                        </button>\n                        <input type=\"range\" class=\"kg-video-volume-slider\" max=\"100\" value=\"100\">\n                    </div>\n                </div>\n            </div>\n            ");
        if !caption.is_empty() {
            out.push_str("<figcaption>");
            normalize_linkedom_html(caption, out);
            out.push_str("</figcaption>");
        }
        out.push_str("\n        </figure>");
    });
}

pub fn render_html_card(node: JsonRef<'_, '_>, out: &mut String) {
    let html = node.get("html").and_then(|v| v.as_str()).unwrap_or("");
    if html.is_empty() {
        return;
    }
    render_with_visibility(node, false, out, |out| {
        out.push_str("\n<!--kg-card-begin: html-->\n");
        out.push_str(html);
        out.push_str("\n<!--kg-card-end: html-->\n");
    });
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use spooky_json::parse_json;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn bench_koenig_cards() {
        let cards_json = r##"[
            {"type":"image","src":"https://example.com/content/images/2026/hero.jpg","width":2400,"height":1600,"alt":"Hero","title":"Hero Title","caption":"<p>Hero <strong>caption</strong></p>","cardWidth":"wide","href":"https://spooky.sh"},
            {"type":"gallery","images":[{"src":"https://example.com/content/images/1.jpg","width":1600,"height":1200,"alt":"One"},{"src":"https://example.com/content/images/2.jpg","width":1600,"height":1200,"alt":"Two"},{"src":"https://example.com/content/images/3.jpg","width":1600,"height":1200,"alt":"Three"}],"caption":"<p>Three shots</p>"},
            {"type":"header","version":2,"layout":"split","size":"large","style":"image","header":"Launch <b>Spooky</b>","subheader":"Pure Rust Ghost 6.80","backgroundColor":"#15171a","backgroundImageSrc":"https://example.com/content/images/hdr.jpg","backgroundImageWidth":2000,"backgroundImageHeight":1200,"buttonEnabled":true,"buttonText":"Get Started","buttonUrl":"https://spooky.sh","buttonColor":"#ffffff","buttonTextColor":"#15171a"},
            {"type":"cta","layout":"immersive","alignment":"left","textValue":"<p>Upgrade your <strong>publication</strong> today.</p>","showButton":true,"buttonText":"Subscribe","buttonUrl":"https://spooky.sh/signup","buttonColor":"#ff0095","buttonTextColor":"#ffffff","backgroundColor":"grey","hasSponsorLabel":true,"sponsorLabel":"<p>SPONSORED</p>","imageUrl":"https://example.com/content/images/cta.jpg","imageWidth":1200,"imageHeight":800},
            {"type":"signup","alignment":"center","layout":"wide","header":"Join our newsletter","subheader":"Weekly deep dives","backgroundColor":"#15171a","backgroundImageSrc":"https://example.com/content/images/sig.jpg","buttonColor":"#ffffff","buttonTextColor":"#15171a","buttonText":"Subscribe","disclaimer":"No spam.","labels":["weekly","rust"]},
            {"type":"product","productImageSrc":"https://example.com/content/images/prod.jpg","productImageWidth":1000,"productImageHeight":800,"productTitle":"Rust Handbook","productDescription":"<p>Deep performance guide</p>","productRatingEnabled":true,"productStarRating":5,"productButtonEnabled":true,"productButton":"Buy Now","productUrl":"https://spooky.sh/book"},
            {"type":"bookmark","url":"https://spooky.sh","metadata":{"title":"Spooky","description":"Fast Ghost content engine","icon":"https://spooky.sh/favicon.ico","thumbnail":"https://spooky.sh/og.png","publisher":"Spooky","author":"Team"},"caption":"Official"},
            {"type":"callout","calloutText":"Important note with <b>HTML</b>","calloutEmoji":"⚡","backgroundColor":"purple"},
            {"type":"video","src":"https://example.com/demo.mp4","caption":"Demo","width":1920,"height":1080,"thumbnailSrc":"https://example.com/thumb.jpg","duration":125.4,"loop":false},
            {"type":"audio","src":"https://example.com/ep1.mp3","title":"Episode 1","duration":1842.0,"thumbnailSrc":"https://example.com/cover.jpg"},
            {"type":"button","buttonText":"Read Docs","buttonUrl":"https://spooky.sh/docs","alignment":"center"},
            {"type":"toggle","heading":"How fast is Spooky?","content":"<p>Sub-millisecond edge rendering.</p>"},
            {"type":"file","src":"https://example.com/guide.pdf","fileTitle":"Architecture Guide","fileCaption":"PDF Whitepaper","fileName":"guide.pdf","fileSize":2457600}
        ]"##;
        let doc = parse_json(cards_json).unwrap();
        let arr = doc.root().as_array().unwrap();
        let site_url = "https://example.com";

        let render_all = |out: &mut String| {
            out.clear();
            for node in arr.iter() {
                match node.get("type").and_then(|v| v.as_str()).unwrap_or("") {
                    "image" => render_image_card(node, site_url, out),
                    "gallery" => render_gallery_card(node, site_url, out),
                    "header" => render_header_card(node, site_url, out),
                    "cta" => render_cta_card(node, out),
                    "signup" => render_signup_card(node, out),
                    "product" => render_product_card(node, out),
                    "bookmark" => render_bookmark_card(node, out),
                    "callout" => render_callout_card(node, out),
                    "video" => render_video_card(node, out),
                    "audio" => render_audio_card(node, out),
                    "button" => render_button_card(node, out),
                    "toggle" => render_toggle_card(node, out),
                    "file" => render_file_card(node, out),
                    _ => {}
                }
            }
            out.len()
        };

        let mut out = String::with_capacity(16_384);
        for _ in 0..50 {
            black_box(render_all(&mut out));
        }
        let iters = 5_000u32;
        let t0 = Instant::now();
        let mut acc = 0usize;
        for _ in 0..iters {
            acc = acc.wrapping_add(black_box(render_all(&mut out)));
        }
        black_box(acc);
        let ns = t0.elapsed().as_nanos() as f64 / iters as f64;
        let mbs = (cards_json.len() as f64 / (1024.0 * 1024.0)) / (ns * 1e-9);
        eprintln!(
            "[bench:spooky-koenig] {:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)",
            "render_13_cards_batch"
        );
    }
}
