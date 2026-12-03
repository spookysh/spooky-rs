//! Complete Ghost 6.80 Content Format Lifecycle for `spooky-core`.
//!
//! Provides:
//! - Lossless `parse_lexical_document` ↔ `serialize_lexical_document`
//! - Lossless card-preserving `document_to_markdown` ↔ `markdown_to_document`
//! - `html_to_document`, `render_document_html`, and single-pass `render_post_bundle`
//! - `extract_media_urls`, `rewrite_document_urls`, and `to_stored_url`
//! - Deterministic block-level 3-way `merge_lexical_documents`

use std::borrow::Cow;

use crate::document::{
    GalleryImage, InlineNode, ListItem, ListType, SpookyBlock, SpookyDocument, FORMAT_BOLD,
    FORMAT_CODE, FORMAT_ITALIC, FORMAT_STRIKETHROUGH, FORMAT_SUBSCRIPT, FORMAT_SUPERSCRIPT,
    FORMAT_UNDERLINE,
};
use spooky_html::{
    escape_html_attr, escape_html_basic, plaintext_and_reading_minutes, sanitize_sandbox_html,
};
use spooky_json::{
    parse_json, push_json_f64, push_json_str, push_json_u64, JsonRef,
};
use spooky_lexical::{lexical_from_html, render_lexical_doc, render_lexical_full};
use spooky_simd as simd;

// ============================================================================
// Public Lifecycle Data Types
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreservedCard {
    pub id: String,
    pub card_type: String,
    pub raw_json: String,
}

impl PreservedCard {
    pub fn write_json(&self, out: &mut String) {
        out.push_str("{\"id\":");
        push_json_str(out, &self.id);
        out.push_str(",\"cardType\":");
        push_json_str(out, &self.card_type);
        out.push_str(",\"rawJson\":");
        push_json_str(out, &self.raw_json);
        out.push('}');
    }

    pub fn parse_list_json(raw: &str) -> Result<Vec<Self>, String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed == "[]" {
            return Ok(Vec::new());
        }
        let doc = parse_json(trimmed).ok_or_else(|| String::from("invalid preserved_cards JSON"))?;
        let arr = doc
            .root()
            .as_array()
            .ok_or_else(|| String::from("preserved_cards must be a JSON array"))?;
        let mut out = Vec::with_capacity(arr.len());
        for item in arr {
            let id = item
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| String::from("preserved card missing id"))?
                .to_string();
            let card_type = item
                .get("cardType")
                .or_else(|| item.get("card_type"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string();
            let raw_json = item
                .get("rawJson")
                .or_else(|| item.get("raw_json"))
                .and_then(|v| v.as_str())
                .ok_or_else(|| String::from("preserved card missing rawJson"))?
                .to_string();
            out.push(PreservedCard {
                id,
                card_type,
                raw_json,
            });
        }
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkdownProjection {
    pub markdown: String,
    pub preserved_cards: Vec<PreservedCard>,
}

impl MarkdownProjection {
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(64 + self.markdown.len() + self.preserved_cards.len() * 128);
        out.push_str("{\"markdown\":");
        push_json_str(&mut out, &self.markdown);
        out.push_str(",\"preservedCards\":[");
        for (i, card) in self.preserved_cards.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            card.write_json(&mut out);
        }
        out.push_str("]}");
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderHtmlResult {
    pub html: String,
    pub errors: Vec<String>,
}

impl RenderHtmlResult {
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(32 + self.html.len() + self.errors.len() * 48);
        out.push_str("{\"html\":");
        push_json_str(&mut out, &self.html);
        out.push_str(",\"errors\":[");
        for (i, e) in self.errors.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_json_str(&mut out, e);
        }
        out.push_str("]}");
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PostBundleInput {
    pub lexical: Option<String>,
    pub markdown: Option<String>,
    pub html: Option<String>,
    pub site_url: String,
    pub additional_images: u32,
    pub sandbox: bool,
}

impl PostBundleInput {
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let doc = parse_json(raw).ok_or_else(|| String::from("invalid PostBundleInput JSON"))?;
        let root = doc.root();
        if !root.is_object() {
            return Err(String::from("PostBundleInput must be a JSON object"));
        }
        let lexical = root.get("lexical").and_then(|v| v.as_str()).map(String::from);
        let markdown = root.get("markdown").and_then(|v| v.as_str()).map(String::from);
        let html = root.get("html").and_then(|v| v.as_str()).map(String::from);
        let site_url = root
            .get("siteUrl")
            .or_else(|| root.get("site_url"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let additional_images = root
            .get("additionalImages")
            .or_else(|| root.get("additional_images"))
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;
        let sandbox = root
            .get("sandbox")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        Ok(Self {
            lexical,
            markdown,
            html,
            site_url,
            additional_images,
            sandbox,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RenderedPostBundle {
    pub lexical: String,
    pub html: String,
    pub plaintext: String,
    pub reading_time: u32,
    pub media_urls: Vec<String>,
    pub errors: Vec<String>,
}

impl RenderedPostBundle {
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(
            128 + self.lexical.len() + self.html.len() + self.plaintext.len(),
        );
        out.push_str("{\"lexical\":");
        push_json_str(&mut out, &self.lexical);
        out.push_str(",\"html\":");
        push_json_str(&mut out, &self.html);
        out.push_str(",\"plaintext\":");
        push_json_str(&mut out, &self.plaintext);
        out.push_str(",\"readingTime\":");
        push_json_u64(&mut out, self.reading_time as u64);
        out.push_str(",\"mediaUrls\":[");
        for (i, u) in self.media_urls.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_json_str(&mut out, u);
        }
        out.push_str("],\"errors\":[");
        for (i, e) in self.errors.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            push_json_str(&mut out, e);
        }
        out.push_str("]}");
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MergeStatus {
    Merged,
    Conflict,
}

impl MergeStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            MergeStatus::Merged => "merged",
            MergeStatus::Conflict => "conflict",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeConflict {
    pub index: usize,
    pub base_json: String,
    pub local_json: String,
    pub remote_json: String,
}

impl MergeConflict {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"index\":");
        push_json_u64(out, self.index as u64);
        out.push_str(",\"baseJson\":");
        push_json_str(out, &self.base_json);
        out.push_str(",\"localJson\":");
        push_json_str(out, &self.local_json);
        out.push_str(",\"remoteJson\":");
        push_json_str(out, &self.remote_json);
        out.push('}');
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MergeResult {
    pub status: MergeStatus,
    pub lexical: String,
    pub conflicts: Vec<MergeConflict>,
}

impl MergeResult {
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(64 + self.lexical.len() + self.conflicts.len() * 128);
        out.push_str("{\"status\":");
        push_json_str(&mut out, self.status.as_str());
        out.push_str(",\"lexical\":");
        push_json_str(&mut out, &self.lexical);
        out.push_str(",\"conflicts\":[");
        for (i, c) in self.conflicts.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            c.write_json(&mut out);
        }
        out.push_str("]}");
        out
    }
}

// ============================================================================
// 1. Parse Ghost 6.80 Lexical JSON -> SpookyDocument
// ============================================================================

/// Parses a Ghost 6.80 Lexical JSON document into the canonical `SpookyDocument` AST.
/// Preserves every block, inline format bitmask, link attribute, and unknown card losslessly.
pub fn parse_lexical_document(lexical_json: &str) -> Result<SpookyDocument, String> {
    let doc = parse_json(lexical_json).ok_or_else(|| String::from("invalid Lexical JSON"))?;
    let root = doc
        .root()
        .get("root")
        .filter(|v| v.is_object())
        .ok_or_else(|| String::from("not a Lexical document (root object missing)"))?;
    if root.get("type").and_then(|v| v.as_str()) != Some("root") {
        return Err(String::from("not a Lexical document (root.type != \"root\")"));
    }
    let children = root
        .get("children")
        .and_then(|v| v.as_array())
        .ok_or_else(|| String::from("not a Lexical document (root.children missing)"))?;

    let version = root
        .get("version")
        .and_then(|v| v.as_u64())
        .unwrap_or(1) as u32;
    let root_meta = collect_extra_fields(root, &["children", "type"]);

    let mut blocks = Vec::with_capacity(children.len());
    for child in children {
        blocks.push(parse_lexical_block(child)?);
    }

    Ok(SpookyDocument {
        version,
        blocks,
        root_meta,
    })
}

fn parse_lexical_block(node: JsonRef<'_, '_>) -> Result<SpookyBlock, String> {
    let ntype = node
        .get("type")
        .and_then(|v| v.as_str())
        .ok_or_else(|| String::from("Lexical block node missing type"))?;

    match ntype {
        "paragraph" => {
            let children = parse_lexical_inlines(node.get("children"));
            let raw_meta = collect_extra_fields(node, &["type", "children"]);
            Ok(SpookyBlock::Paragraph { children, raw_meta })
        }
        "extended-heading" | "heading" => {
            let tag = node.get("tag").and_then(|v| v.as_str()).unwrap_or("h2");
            let level = parse_heading_level(tag);
            let children = parse_lexical_inlines(node.get("children"));
            // Preserve original node type ("extended-heading" vs "heading") inside raw_meta.
            let raw_meta = collect_extra_fields(node, &["tag", "children"]);
            Ok(SpookyBlock::Heading {
                level,
                children,
                raw_meta,
            })
        }
        "list" => Ok(parse_lexical_list(node)),
        "extended-quote" | "quote" => {
            let children = parse_lexical_inlines(node.get("children"));
            let raw_meta = collect_extra_fields(node, &["children"]);
            Ok(SpookyBlock::Quote { children, raw_meta })
        }
        "codeblock" => {
            let code = node
                .get("code")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let language = node
                .get("language")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let caption = node
                .get("caption")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            let raw_extra = collect_extra_fields(node, &["type", "code", "language", "caption"]);
            Ok(SpookyBlock::CodeBlock {
                code,
                language,
                caption,
                raw_extra,
            })
        }
        "horizontalrule" => {
            // Preserve as opaque if unusual extra fields exist beyond type/version
            let extra = collect_extra_fields(node, &["type", "version"]);
            if extra.is_some() {
                Ok(SpookyBlock::OpaqueCard {
                    node_type: ntype.to_string(),
                    raw_json: node.to_json_string(),
                })
            } else {
                Ok(SpookyBlock::HorizontalRule)
            }
        }
        "image" => {
            let src = node
                .get("src")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let alt = node.get("alt").and_then(|v| v.as_str()).map(String::from);
            let title = node.get("title").and_then(|v| v.as_str()).map(String::from);
            let caption = node
                .get("caption")
                .and_then(|v| v.as_str())
                .map(String::from);
            let width = node.get("width").and_then(|v| v.as_u64());
            let height = node.get("height").and_then(|v| v.as_u64());
            let card_width = node
                .get("cardWidth")
                .and_then(|v| v.as_str())
                .map(String::from);
            let href = node.get("href").and_then(|v| v.as_str()).map(String::from);
            let raw_extra = collect_extra_fields(
                node,
                &[
                    "type",
                    "src",
                    "alt",
                    "title",
                    "caption",
                    "width",
                    "height",
                    "cardWidth",
                    "href",
                ],
            );
            Ok(SpookyBlock::Image {
                src,
                alt,
                title,
                caption,
                width,
                height,
                card_width,
                href,
                raw_extra,
            })
        }
        "gallery" => {
            let mut images = Vec::new();
            if let Some(arr) = node.get("images").and_then(|v| v.as_array()) {
                images.reserve(arr.len());
                for img in arr {
                    images.push(GalleryImage {
                        src: img
                            .get("src")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        width: img.get("width").and_then(|v| v.as_u64()),
                        height: img.get("height").and_then(|v| v.as_u64()),
                        alt: img.get("alt").and_then(|v| v.as_str()).map(String::from),
                        title: img.get("title").and_then(|v| v.as_str()).map(String::from),
                        caption: img
                            .get("caption")
                            .and_then(|v| v.as_str())
                            .map(String::from),
                        file_name: img
                            .get("fileName")
                            .and_then(|v| v.as_str())
                            .map(String::from),
                        raw_extra: collect_extra_fields(
                            img,
                            &[
                                "src", "width", "height", "alt", "title", "caption", "fileName",
                            ],
                        ),
                    });
                }
            }
            let caption = node
                .get("caption")
                .and_then(|v| v.as_str())
                .map(String::from);
            let raw_extra = collect_extra_fields(node, &["type", "images", "caption"]);
            Ok(SpookyBlock::Gallery {
                images,
                caption,
                raw_extra,
            })
        }
        "callout" => {
            let text = node
                .get("calloutText")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let emoji = node
                .get("calloutEmoji")
                .and_then(|v| v.as_str())
                .map(String::from);
            let background_color = node
                .get("backgroundColor")
                .and_then(|v| v.as_str())
                .map(String::from);
            let raw_extra = collect_extra_fields(
                node,
                &["type", "calloutText", "calloutEmoji", "backgroundColor"],
            );
            Ok(SpookyBlock::Callout {
                text,
                emoji,
                background_color,
                raw_extra,
            })
        }
        "bookmark" => {
            let url = node
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let metadata_json = node
                .get("metadata")
                .filter(|v| !v.is_null())
                .map(|v| v.to_json_string());
            let caption = node
                .get("caption")
                .and_then(|v| v.as_str())
                .map(String::from);
            let raw_extra = collect_extra_fields(node, &["type", "url", "metadata", "caption"]);
            Ok(SpookyBlock::Bookmark {
                url,
                metadata_json,
                caption,
                raw_extra,
            })
        }
        "toggle" => {
            let heading = node
                .get("heading")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let content = node
                .get("content")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let raw_extra = collect_extra_fields(node, &["type", "heading", "content"]);
            Ok(SpookyBlock::Toggle {
                heading,
                content,
                raw_extra,
            })
        }
        "html" => {
            let html = node
                .get("html")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let visibility_json = node
                .get("visibility")
                .filter(|v| !v.is_null())
                .map(|v| v.to_json_string());
            let raw_extra = collect_extra_fields(node, &["type", "html", "visibility"]);
            Ok(SpookyBlock::Html {
                html,
                visibility_json,
                raw_extra,
            })
        }
        "embed" => {
            let url = node
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let html = node.get("html").and_then(|v| v.as_str()).map(String::from);
            let metadata_json = node
                .get("metadata")
                .filter(|v| !v.is_null())
                .map(|v| v.to_json_string());
            let caption = node
                .get("caption")
                .and_then(|v| v.as_str())
                .map(String::from);
            let raw_extra =
                collect_extra_fields(node, &["type", "url", "html", "metadata", "caption"]);
            Ok(SpookyBlock::Embed {
                url,
                html,
                metadata_json,
                caption,
                raw_extra,
            })
        }
        "video" => {
            let src = node
                .get("src")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let caption = node
                .get("caption")
                .and_then(|v| v.as_str())
                .map(String::from);
            let width = node.get("width").and_then(|v| v.as_u64());
            let height = node.get("height").and_then(|v| v.as_u64());
            let thumbnail_src = node
                .get("thumbnailSrc")
                .and_then(|v| v.as_str())
                .map(String::from);
            let raw_extra = collect_extra_fields(
                node,
                &["type", "src", "caption", "width", "height", "thumbnailSrc"],
            );
            Ok(SpookyBlock::Video {
                src,
                caption,
                width,
                height,
                thumbnail_src,
                raw_extra,
            })
        }
        "audio" => {
            let src = node
                .get("src")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = node.get("title").and_then(|v| v.as_str()).map(String::from);
            let duration = node.get("duration").and_then(|v| v.as_f64());
            let thumbnail_src = node
                .get("thumbnailSrc")
                .and_then(|v| v.as_str())
                .map(String::from);
            let raw_extra = collect_extra_fields(
                node,
                &["type", "src", "title", "duration", "thumbnailSrc"],
            );
            Ok(SpookyBlock::Audio {
                src,
                title,
                duration,
                thumbnail_src,
                raw_extra,
            })
        }
        "button" => {
            let text = node
                .get("buttonText")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let url = node
                .get("buttonUrl")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let alignment = node
                .get("alignment")
                .and_then(|v| v.as_str())
                .map(String::from);
            let raw_extra =
                collect_extra_fields(node, &["type", "buttonText", "buttonUrl", "alignment"]);
            Ok(SpookyBlock::Button {
                text,
                url,
                alignment,
                raw_extra,
            })
        }
        "paywall" => {
            let extra = collect_extra_fields(node, &["type", "version"]);
            if extra.is_some() {
                Ok(SpookyBlock::OpaqueCard {
                    node_type: ntype.to_string(),
                    raw_json: node.to_json_string(),
                })
            } else {
                Ok(SpookyBlock::Paywall)
            }
        }
        // Lossless passthrough for `header`, `signup`, `call-to-action`, `product`, `file`,
        // `email`, `email-cta`, `transistor`, `markdown`, `aside`, or any unknown future card.
        _ => Ok(SpookyBlock::OpaqueCard {
            node_type: ntype.to_string(),
            raw_json: node.to_json_string(),
        }),
    }
}

fn parse_lexical_list(node: JsonRef<'_, '_>) -> SpookyBlock {
    let list_type = match node.get("listType").and_then(|v| v.as_str()) {
        Some("number") => ListType::Number,
        Some("check") => ListType::Check,
        Some("bullet") => ListType::Bullet,
        _ => {
            if node.get("tag").and_then(|v| v.as_str()) == Some("ol") {
                ListType::Number
            } else {
                ListType::Bullet
            }
        }
    };
    let start = node.get("start").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
    let raw_meta = collect_extra_fields(node, &["type", "listType", "start", "tag", "children"]);
    let mut items: Vec<ListItem> = Vec::new();

    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        for (idx, child) in children.iter().enumerate() {
            if child.get("type").and_then(|v| v.as_str()) != Some("listitem") {
                continue;
            }
            // Check if this listitem is a wrapper around a nested list (standard Lexical pattern).
            if let Some(li_children) = child.get("children").and_then(|v| v.as_array()) {
                if li_children.len() == 1
                    && li_children
                        .first()
                        .and_then(|c| c.get("type"))
                        .and_then(|t| t.as_str())
                        == Some("list")
                {
                    let nested_list = parse_lexical_list(li_children.first().unwrap());
                    if let Some(prev) = items.last_mut() {
                        prev.nested.push(nested_list);
                        continue;
                    }
                }
            }

            let value = child
                .get("value")
                .and_then(|v| v.as_u64())
                .unwrap_or((idx + 1) as u64) as u32;
            let checked = child.get("checked").and_then(|v| v.as_bool());
            let mut inline_children = Vec::new();
            let mut nested = Vec::new();
            if let Some(li_children) = child.get("children").and_then(|v| v.as_array()) {
                for lc in li_children {
                    if lc.get("type").and_then(|v| v.as_str()) == Some("list") {
                        nested.push(parse_lexical_list(lc));
                    } else {
                        inline_children.push(parse_lexical_inline(lc));
                    }
                }
            }
            let li_meta = collect_extra_fields(child, &["type", "value", "checked", "children"]);
            items.push(ListItem {
                value,
                checked,
                children: inline_children,
                nested,
                raw_meta: li_meta,
            });
        }
    }

    SpookyBlock::List {
        list_type,
        start,
        items,
        raw_meta,
    }
}

fn parse_lexical_inlines(children: Option<JsonRef<'_, '_>>) -> Vec<InlineNode> {
    let mut out = Vec::new();
    if let Some(arr) = children.and_then(|v| v.as_array()) {
        out.reserve(arr.len());
        for child in arr {
            out.push(parse_lexical_inline(child));
        }
    }
    out
}

fn parse_lexical_inline(node: JsonRef<'_, '_>) -> InlineNode {
    let ntype = node.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match ntype {
        "extended-text" | "text" | "tk" | "tab" => {
            let default_t = if ntype == "tab" { "\t" } else { "" };
            let text = node
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or(default_t)
                .to_string();
            let format = node.get("format").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let style = node
                .get("style")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let mode = node
                .get("mode")
                .and_then(|v| v.as_str())
                .unwrap_or("normal")
                .to_string();
            let detail = node.get("detail").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
            let raw_extra = collect_extra_fields(
                node,
                &["type", "text", "format", "style", "mode", "detail"],
            );
            InlineNode::Text {
                text,
                format,
                style,
                mode,
                detail,
                node_type: if ntype == "extended-text" {
                    None
                } else {
                    Some(ntype.to_string())
                },
                raw_extra,
            }
        }
        "link" => {
            let url = node
                .get("url")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let rel = node.get("rel").and_then(|v| v.as_str()).map(String::from);
            let target = node
                .get("target")
                .and_then(|v| v.as_str())
                .map(String::from);
            let title = node.get("title").and_then(|v| v.as_str()).map(String::from);
            let children = parse_lexical_inlines(node.get("children"));
            let raw_extra = collect_extra_fields(
                node,
                &["type", "url", "rel", "target", "title", "children"],
            );
            InlineNode::Link {
                url,
                rel,
                target,
                title,
                children,
                raw_extra,
            }
        }
        "linebreak" => InlineNode::LineBreak,
        _ => InlineNode::OpaqueInline {
            node_type: ntype.to_string(),
            raw_json: node.to_json_string(),
        },
    }
}

fn parse_heading_level(tag: &str) -> u8 {
    match tag {
        "h1" | "H1" => 1,
        "h2" | "H2" => 2,
        "h3" | "H3" => 3,
        "h4" | "H4" => 4,
        "h5" | "H5" => 5,
        "h6" | "H6" => 6,
        _ => 2,
    }
}

/// Collects all object keys NOT in `skip` into a compact JSON object string (or `None` if empty).
fn collect_extra_fields(node: JsonRef<'_, '_>, skip: &[&str]) -> Option<String> {
    let obj = node.as_object()?;
    let mut out = String::new();
    let mut count = 0usize;
    for (k, v) in obj {
        if skip.contains(&k) {
            continue;
        }
        if count == 0 {
            out.push('{');
        } else {
            out.push(',');
        }
        push_json_str(&mut out, k);
        out.push(':');
        v.write_json(&mut out);
        count += 1;
    }
    if count == 0 {
        None
    } else {
        out.push('}');
        Some(out)
    }
}

// ============================================================================
// 2. Serialize SpookyDocument -> Ghost 6.80 Lexical JSON
// ============================================================================

/// Serializes a `SpookyDocument` back into valid Ghost 6.80 Lexical JSON.
/// Round-trip invariant: `parse_lexical_document` -> `serialize_lexical_document`
/// preserves every block, inline format bitmask, link attribute, and opaque card losslessly.
pub fn serialize_lexical_document(doc: &SpookyDocument) -> String {
    let mut out = String::with_capacity(128 + doc.blocks.len() * 128);
    out.push_str("{\"root\":{\"children\":[");
    for (i, block) in doc.blocks.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        serialize_lexical_block(block, &mut out);
    }
    out.push_str("],\"type\":\"root\"");
    if let Some(meta) = doc.root_meta.as_deref() {
        let written = append_extra_object_fields(meta, &["children", "type"], &mut out);
        if !written.has_direction {
            out.push_str(",\"direction\":\"ltr\"");
        }
        if !written.has_format {
            out.push_str(",\"format\":\"\"");
        }
        if !written.has_indent {
            out.push_str(",\"indent\":0");
        }
        if !written.has_version {
            out.push_str(",\"version\":");
            push_json_u64(&mut out, doc.version as u64);
        }
    } else {
        out.push_str(",\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"version\":");
        push_json_u64(&mut out, doc.version as u64);
    }
    out.push_str("}}");
    out
}

pub(crate) fn serialize_single_block_lexical(block: &SpookyBlock) -> String {
    let mut out = String::with_capacity(128);
    serialize_lexical_block(block, &mut out);
    out
}

#[derive(Default)]
struct MetaFlags {
    has_direction: bool,
    has_format: bool,
    has_indent: bool,
    has_version: bool,
}

#[inline]
fn contains_quoted_key(raw_json: &str, key: &str) -> bool {
    let rb = raw_json.as_bytes();
    let kb = key.as_bytes();
    let need = kb.len() + 3; // `"key":`
    if rb.len() < need {
        return false;
    }
    let mut i = 0usize;
    while i + need <= rb.len() {
        let Some(rel) = simd::find_byte(&rb[i..rb.len() - kb.len() - 2], b'"') else {
            return false;
        };
        let p = i + rel;
        if &rb[p + 1..p + 1 + kb.len()] == kb
            && rb[p + 1 + kb.len()] == b'"'
            && rb[p + 2 + kb.len()] == b':'
        {
            return true;
        }
        i = p + 1;
    }
    false
}

/// Fast-path raw extra JSON object splicing without per-node `parse_json` allocations.
/// Falls back to full `parse_json` only if any `skip` key appears inside `raw_json` or it is not
/// a compact `{...}` object string.
fn append_extra_object_fields(raw_json: &str, skip: &[&str], out: &mut String) -> MetaFlags {
    let mut flags = MetaFlags::default();
    let trimmed = raw_json.trim();
    if trimmed.len() >= 2 && trimmed.starts_with('{') && trimmed.ends_with('}') {
        let inner = &trimmed[1..trimmed.len() - 1];
        if inner.is_empty() {
            return flags;
        }
        // Standard Ghost default block metadata exact fast path!
        if trimmed == "{\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"version\":1}" {
            flags.has_direction = true;
            flags.has_format = true;
            flags.has_indent = true;
            flags.has_version = true;
            out.push(',');
            out.push_str(inner);
            return flags;
        }
        if trimmed == "{\"version\":1}" {
            flags.has_version = true;
            out.push_str(",\"version\":1");
            return flags;
        }
        // General zero-parse fast path: if no `skip` key appears anywhere in `trimmed`, splice directly!
        let has_skip = skip.iter().any(|&k| contains_quoted_key(trimmed, k));
        if !has_skip {
            flags.has_direction = contains_quoted_key(trimmed, "direction");
            flags.has_format = contains_quoted_key(trimmed, "format");
            flags.has_indent = contains_quoted_key(trimmed, "indent");
            flags.has_version = contains_quoted_key(trimmed, "version");
            out.push(',');
            out.push_str(inner);
            return flags;
        }
    }
    let Some(doc) = parse_json(raw_json) else {
        return flags;
    };
    let Some(obj) = doc.root().as_object() else {
        return flags;
    };
    for (k, v) in obj {
        if skip.contains(&k) {
            continue;
        }
        match k {
            "direction" => flags.has_direction = true,
            "format" => flags.has_format = true,
            "indent" => flags.has_indent = true,
            "version" => flags.has_version = true,
            _ => {}
        }
        out.push(',');
        push_json_str(out, k);
        out.push(':');
        v.write_json(out);
    }
    flags
}

fn extract_meta_type<'a>(raw_meta: &'a Option<String>, default: &'a str) -> Cow<'a, str> {
    if let Some(meta) = raw_meta {
        // Zero-parse fast path: find `"type":"..."` with no escapes.
        if let Some(pos) = meta.find("\"type\":\"") {
            let start = pos + 8;
            let rest = &meta.as_bytes()[start..];
            if let Some(rel) = simd::find_json_str_special(rest) {
                if rest[rel] == b'"' {
                    return Cow::Borrowed(&meta[start..start + rel]);
                }
            }
        } else if !meta.contains("\"type\"") {
            return Cow::Borrowed(default);
        }
        if let Some(doc) = parse_json(meta) {
            if let Some(t) = doc.root().get("type").and_then(|v| v.as_str()) {
                return Cow::Owned(t.to_string());
            }
        }
    }
    Cow::Borrowed(default)
}

fn append_block_meta(raw_meta: &Option<String>, skip: &[&str], out: &mut String) {
    if let Some(meta) = raw_meta {
        let flags = append_extra_object_fields(meta, skip, out);
        if !flags.has_direction {
            out.push_str(",\"direction\":\"ltr\"");
        }
        if !flags.has_format {
            out.push_str(",\"format\":\"\"");
        }
        if !flags.has_indent {
            out.push_str(",\"indent\":0");
        }
        if !flags.has_version {
            out.push_str(",\"version\":1");
        }
    } else {
        out.push_str(",\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"version\":1");
    }
}

fn append_card_extra(raw_extra: &Option<String>, skip: &[&str], out: &mut String) {
    if let Some(extra) = raw_extra {
        let flags = append_extra_object_fields(extra, skip, out);
        if !flags.has_version {
            out.push_str(",\"version\":1");
        }
    } else {
        out.push_str(",\"version\":1");
    }
}

fn serialize_lexical_block(block: &SpookyBlock, out: &mut String) {
    match block {
        SpookyBlock::Paragraph { children, raw_meta } => {
            out.push_str("{\"type\":\"paragraph\",\"children\":");
            serialize_lexical_inlines(children, out);
            append_block_meta(raw_meta, &["type", "children"], out);
            out.push('}');
        }
        SpookyBlock::Heading {
            level,
            children,
            raw_meta,
        } => {
            let ntype = extract_meta_type(raw_meta, "extended-heading");
            let tag = match level {
                1 => "h1",
                2 => "h2",
                3 => "h3",
                4 => "h4",
                5 => "h5",
                6 => "h6",
                _ => "h2",
            };
            out.push_str("{\"type\":");
            push_json_str(out, &ntype);
            out.push_str(",\"tag\":\"");
            out.push_str(tag);
            out.push_str("\",\"children\":");
            serialize_lexical_inlines(children, out);
            append_block_meta(raw_meta, &["type", "tag", "children"], out);
            out.push('}');
        }
        SpookyBlock::List {
            list_type,
            start,
            items,
            raw_meta,
        } => {
            let tag = if *list_type == ListType::Number {
                "ol"
            } else {
                "ul"
            };
            out.push_str("{\"type\":\"list\",\"listType\":\"");
            out.push_str(list_type.as_str());
            out.push_str("\",\"start\":");
            push_json_u64(out, *start as u64);
            out.push_str(",\"tag\":\"");
            out.push_str(tag);
            out.push_str("\",\"children\":[");
            let mut first = true;
            for item in items {
                if !first {
                    out.push(',');
                }
                first = false;
                out.push_str("{\"type\":\"listitem\",\"value\":");
                push_json_u64(out, item.value as u64);
                if let Some(checked) = item.checked {
                    out.push_str(",\"checked\":");
                    out.push_str(if checked { "true" } else { "false" });
                }
                out.push_str(",\"children\":");
                serialize_lexical_inlines(&item.children, out);
                append_block_meta(&item.raw_meta, &["type", "value", "checked", "children"], out);
                out.push('}');

                // Emit nested sub-lists in standard Ghost Lexical wrapper `listitem` nodes.
                for nested_list in &item.nested {
                    out.push_str(",{\"type\":\"listitem\",\"value\":");
                    push_json_u64(out, item.value as u64);
                    out.push_str(",\"children\":[");
                    serialize_lexical_block(nested_list, out);
                    out.push_str("],\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"version\":1}");
                }
            }
            out.push(']');
            append_block_meta(raw_meta, &["type", "listType", "start", "tag", "children"], out);
            out.push('}');
        }
        SpookyBlock::Quote { children, raw_meta } => {
            let ntype = extract_meta_type(raw_meta, "extended-quote");
            out.push_str("{\"type\":");
            push_json_str(out, &ntype);
            out.push_str(",\"children\":");
            serialize_lexical_inlines(children, out);
            append_block_meta(raw_meta, &["type", "children"], out);
            out.push('}');
        }
        SpookyBlock::CodeBlock {
            code,
            language,
            caption,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"codeblock\",\"code\":");
            push_json_str(out, code);
            out.push_str(",\"language\":");
            push_json_str(out, language.as_deref().unwrap_or(""));
            out.push_str(",\"caption\":");
            push_json_str(out, caption.as_deref().unwrap_or(""));
            append_card_extra(raw_extra, &["type", "code", "language", "caption"], out);
            out.push('}');
        }
        SpookyBlock::HorizontalRule => {
            out.push_str("{\"type\":\"horizontalrule\",\"version\":1}");
        }
        SpookyBlock::Image {
            src,
            alt,
            title,
            caption,
            width,
            height,
            card_width,
            href,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"image\",\"src\":");
            push_json_str(out, src);
            if let Some(w) = width {
                out.push_str(",\"width\":");
                push_json_u64(out, *w);
            }
            if let Some(h) = height {
                out.push_str(",\"height\":");
                push_json_u64(out, *h);
            }
            out.push_str(",\"title\":");
            push_json_str(out, title.as_deref().unwrap_or(""));
            out.push_str(",\"alt\":");
            push_json_str(out, alt.as_deref().unwrap_or(""));
            out.push_str(",\"caption\":");
            push_json_str(out, caption.as_deref().unwrap_or(""));
            out.push_str(",\"cardWidth\":");
            push_json_str(out, card_width.as_deref().unwrap_or("regular"));
            out.push_str(",\"href\":");
            push_json_str(out, href.as_deref().unwrap_or(""));
            append_card_extra(
                raw_extra,
                &[
                    "type",
                    "src",
                    "width",
                    "height",
                    "title",
                    "alt",
                    "caption",
                    "cardWidth",
                    "href",
                ],
                out,
            );
            out.push('}');
        }
        SpookyBlock::Gallery {
            images,
            caption,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"gallery\",\"images\":[");
            for (i, img) in images.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str("{\"src\":");
                push_json_str(out, &img.src);
                if let Some(w) = img.width {
                    out.push_str(",\"width\":");
                    push_json_u64(out, w);
                }
                if let Some(h) = img.height {
                    out.push_str(",\"height\":");
                    push_json_u64(out, h);
                }
                if let Some(alt) = img.alt.as_deref() {
                    out.push_str(",\"alt\":");
                    push_json_str(out, alt);
                }
                if let Some(title) = img.title.as_deref() {
                    out.push_str(",\"title\":");
                    push_json_str(out, title);
                }
                if let Some(cap) = img.caption.as_deref() {
                    out.push_str(",\"caption\":");
                    push_json_str(out, cap);
                }
                if let Some(fname) = img.file_name.as_deref() {
                    out.push_str(",\"fileName\":");
                    push_json_str(out, fname);
                }
                if let Some(extra) = img.raw_extra.as_deref() {
                    let _ = append_extra_object_fields(
                        extra,
                        &[
                            "src", "width", "height", "alt", "title", "caption", "fileName",
                        ],
                        out,
                    );
                }
                out.push('}');
            }
            out.push(']');
            if let Some(cap) = caption {
                out.push_str(",\"caption\":");
                push_json_str(out, cap);
            }
            append_card_extra(raw_extra, &["type", "images", "caption"], out);
            out.push('}');
        }
        SpookyBlock::Callout {
            text,
            emoji,
            background_color,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"callout\",\"calloutText\":");
            push_json_str(out, text);
            if let Some(e) = emoji {
                out.push_str(",\"calloutEmoji\":");
                push_json_str(out, e);
            }
            out.push_str(",\"backgroundColor\":");
            push_json_str(out, background_color.as_deref().unwrap_or("blue"));
            append_card_extra(
                raw_extra,
                &["type", "calloutText", "calloutEmoji", "backgroundColor"],
                out,
            );
            out.push('}');
        }
        SpookyBlock::Bookmark {
            url,
            metadata_json,
            caption,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"bookmark\",\"url\":");
            push_json_str(out, url);
            if let Some(meta) = metadata_json {
                out.push_str(",\"metadata\":");
                if let Some(parsed) = parse_json(meta) {
                    parsed.root().write_json(out);
                } else {
                    out.push_str("{}");
                }
            }
            if let Some(cap) = caption {
                out.push_str(",\"caption\":");
                push_json_str(out, cap);
            }
            append_card_extra(raw_extra, &["type", "url", "metadata", "caption"], out);
            out.push('}');
        }
        SpookyBlock::Toggle {
            heading,
            content,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"toggle\",\"heading\":");
            push_json_str(out, heading);
            out.push_str(",\"content\":");
            push_json_str(out, content);
            append_card_extra(raw_extra, &["type", "heading", "content"], out);
            out.push('}');
        }
        SpookyBlock::Html {
            html,
            visibility_json,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"html\",\"html\":");
            push_json_str(out, html);
            if let Some(vis) = visibility_json {
                out.push_str(",\"visibility\":");
                if let Some(parsed) = parse_json(vis) {
                    parsed.root().write_json(out);
                } else {
                    out.push_str("{}");
                }
            }
            append_card_extra(raw_extra, &["type", "html", "visibility"], out);
            out.push('}');
        }
        SpookyBlock::Embed {
            url,
            html,
            metadata_json,
            caption,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"embed\",\"url\":");
            push_json_str(out, url);
            if let Some(h) = html {
                out.push_str(",\"html\":");
                push_json_str(out, h);
            }
            if let Some(meta) = metadata_json {
                out.push_str(",\"metadata\":");
                if let Some(parsed) = parse_json(meta) {
                    parsed.root().write_json(out);
                } else {
                    out.push_str("{}");
                }
            }
            if let Some(cap) = caption {
                out.push_str(",\"caption\":");
                push_json_str(out, cap);
            }
            append_card_extra(
                raw_extra,
                &["type", "url", "html", "metadata", "caption"],
                out,
            );
            out.push('}');
        }
        SpookyBlock::Video {
            src,
            caption,
            width,
            height,
            thumbnail_src,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"video\",\"src\":");
            push_json_str(out, src);
            if let Some(cap) = caption {
                out.push_str(",\"caption\":");
                push_json_str(out, cap);
            }
            if let Some(w) = width {
                out.push_str(",\"width\":");
                push_json_u64(out, *w);
            }
            if let Some(h) = height {
                out.push_str(",\"height\":");
                push_json_u64(out, *h);
            }
            if let Some(thumb) = thumbnail_src {
                out.push_str(",\"thumbnailSrc\":");
                push_json_str(out, thumb);
            }
            append_card_extra(
                raw_extra,
                &["type", "src", "caption", "width", "height", "thumbnailSrc"],
                out,
            );
            out.push('}');
        }
        SpookyBlock::Audio {
            src,
            title,
            duration,
            thumbnail_src,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"audio\",\"src\":");
            push_json_str(out, src);
            if let Some(t) = title {
                out.push_str(",\"title\":");
                push_json_str(out, t);
            }
            if let Some(d) = duration {
                out.push_str(",\"duration\":");
                push_json_f64(out, *d);
            }
            if let Some(thumb) = thumbnail_src {
                out.push_str(",\"thumbnailSrc\":");
                push_json_str(out, thumb);
            }
            append_card_extra(
                raw_extra,
                &["type", "src", "title", "duration", "thumbnailSrc"],
                out,
            );
            out.push('}');
        }
        SpookyBlock::Button {
            text,
            url,
            alignment,
            raw_extra,
        } => {
            out.push_str("{\"type\":\"button\",\"buttonText\":");
            push_json_str(out, text);
            out.push_str(",\"buttonUrl\":");
            push_json_str(out, url);
            out.push_str(",\"alignment\":");
            push_json_str(out, alignment.as_deref().unwrap_or("center"));
            append_card_extra(
                raw_extra,
                &["type", "buttonText", "buttonUrl", "alignment"],
                out,
            );
            out.push('}');
        }
        SpookyBlock::Paywall => {
            out.push_str("{\"type\":\"paywall\",\"version\":1}");
        }
        SpookyBlock::OpaqueCard { raw_json, .. } => {
            if let Some(parsed) = parse_json(raw_json) {
                parsed.root().write_json(out);
            } else {
                out.push_str(raw_json);
            }
        }
    }
}

fn serialize_lexical_inlines(nodes: &[InlineNode], out: &mut String) {
    out.push('[');
    for (i, node) in nodes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        match node {
            InlineNode::Text {
                text,
                format,
                style,
                mode,
                detail,
                node_type,
                raw_extra,
            } => {
                let ntype = node_type.as_deref().unwrap_or("extended-text");
                out.push_str("{\"type\":");
                push_json_str(out, ntype);
                out.push_str(",\"text\":");
                push_json_str(out, text);
                out.push_str(",\"format\":");
                push_json_u64(out, *format as u64);
                out.push_str(",\"style\":");
                push_json_str(out, style);
                out.push_str(",\"mode\":");
                push_json_str(out, mode);
                out.push_str(",\"detail\":");
                push_json_u64(out, *detail as u64);
                append_card_extra(
                    raw_extra,
                    &["type", "text", "format", "style", "mode", "detail"],
                    out,
                );
                out.push('}');
            }
            InlineNode::Link {
                url,
                rel,
                target,
                title,
                children,
                raw_extra,
            } => {
                out.push_str("{\"type\":\"link\",\"url\":");
                push_json_str(out, url);
                if let Some(r) = rel {
                    out.push_str(",\"rel\":");
                    push_json_str(out, r);
                } else {
                    out.push_str(",\"rel\":null");
                }
                if let Some(t) = target {
                    out.push_str(",\"target\":");
                    push_json_str(out, t);
                } else {
                    out.push_str(",\"target\":null");
                }
                if let Some(ti) = title {
                    out.push_str(",\"title\":");
                    push_json_str(out, ti);
                } else {
                    out.push_str(",\"title\":null");
                }
                out.push_str(",\"children\":");
                serialize_lexical_inlines(children, out);
                append_block_meta(
                    raw_extra,
                    &["type", "url", "rel", "target", "title", "children"],
                    out,
                );
                out.push('}');
            }
            InlineNode::LineBreak => {
                out.push_str("{\"type\":\"linebreak\",\"version\":1}");
            }
            InlineNode::OpaqueInline { raw_json, .. } => {
                if let Some(parsed) = parse_json(raw_json) {
                    parsed.root().write_json(out);
                } else {
                    out.push_str(raw_json);
                }
            }
        }
    }
    out.push(']');
}

// ============================================================================
// 3. SpookyDocument -> MarkdownProjection (Lossless Card Anchors)
// ============================================================================

/// Projects a `SpookyDocument` into clean GFM Markdown while preserving rich Ghost cards
/// via standalone `<!-- spooky-card:cN -->` anchor lines + sidecar JSON.
pub fn document_to_markdown(doc: &SpookyDocument) -> MarkdownProjection {
    let mut markdown = String::with_capacity(doc.blocks.len() * 96);
    let mut preserved: Vec<PreservedCard> = Vec::new();
    let mut scratch = String::new();

    for (idx, block) in doc.blocks.iter().enumerate() {
        if idx > 0 {
            markdown.push_str("\n\n");
        }
        match block {
            SpookyBlock::Paragraph { children, .. } => {
                emit_inlines_markdown(children, &mut markdown);
            }
            SpookyBlock::Heading {
                level, children, ..
            } => {
                let lvl = (*level).clamp(1, 6) as usize;
                for _ in 0..lvl {
                    markdown.push('#');
                }
                markdown.push(' ');
                emit_inlines_markdown(children, &mut markdown);
            }
            SpookyBlock::List {
                list_type,
                start,
                items,
                ..
            } => {
                emit_list_markdown(*list_type, *start, items, 0, &mut markdown);
            }
            SpookyBlock::Quote { children, .. } => {
                scratch.clear();
                emit_inlines_markdown(children, &mut scratch);
                for (li, l) in scratch.split('\n').enumerate() {
                    if li > 0 {
                        markdown.push('\n');
                    }
                    markdown.push_str("> ");
                    markdown.push_str(l);
                }
            }
            SpookyBlock::CodeBlock {
                code,
                language,
                caption,
                raw_extra,
            } => {
                let has_caption = caption.as_deref().is_some_and(|c| !c.is_empty());
                if has_caption || has_non_version_extra(raw_extra) {
                    push_preserved_card_into(block, &mut preserved, &mut markdown);
                } else {
                    let fence = choose_code_fence(code);
                    markdown.push_str(fence);
                    if let Some(lang) = language {
                        markdown.push_str(lang.trim());
                    }
                    markdown.push('\n');
                    markdown.push_str(code);
                    if !code.ends_with('\n') {
                        markdown.push('\n');
                    }
                    markdown.push_str(fence);
                }
            }
            SpookyBlock::HorizontalRule => {
                markdown.push_str("---");
            }
            SpookyBlock::Image {
                src,
                alt,
                title,
                caption,
                card_width,
                href,
                raw_extra,
                ..
            } => {
                let is_rich = caption.as_deref().is_some_and(|s| !s.is_empty())
                    || href.as_deref().is_some_and(|s| !s.is_empty())
                    || title.as_deref().is_some_and(|s| !s.is_empty())
                    || card_width
                        .as_deref()
                        .is_some_and(|w| !w.is_empty() && w != "regular")
                    || has_non_version_extra(raw_extra);
                if is_rich {
                    push_preserved_card_into(block, &mut preserved, &mut markdown);
                } else {
                    markdown.push_str("![");
                    markdown.push_str(alt.as_deref().unwrap_or(""));
                    markdown.push_str("](");
                    markdown.push_str(src);
                    markdown.push(')');
                }
            }
            SpookyBlock::Gallery { .. }
            | SpookyBlock::Callout { .. }
            | SpookyBlock::Bookmark { .. }
            | SpookyBlock::Toggle { .. }
            | SpookyBlock::Html { .. }
            | SpookyBlock::Embed { .. }
            | SpookyBlock::Video { .. }
            | SpookyBlock::Audio { .. }
            | SpookyBlock::Button { .. }
            | SpookyBlock::Paywall
            | SpookyBlock::OpaqueCard { .. } => {
                push_preserved_card_into(block, &mut preserved, &mut markdown);
            }
        }
    }

    MarkdownProjection {
        markdown,
        preserved_cards: preserved,
    }
}

fn push_preserved_card_into(
    block: &SpookyBlock,
    preserved: &mut Vec<PreservedCard>,
    markdown: &mut String,
) {
    let idx = preserved.len();
    let mut id = String::with_capacity(8);
    id.push('c');
    push_json_u64(&mut id, idx as u64);
    let raw_json = serialize_single_block_lexical(block);
    markdown.push_str("<!-- spooky-card:");
    markdown.push_str(&id);
    markdown.push_str(" -->");
    preserved.push(PreservedCard {
        id,
        card_type: block.kind_name().to_string(),
        raw_json,
    });
}

fn has_non_version_extra(raw_extra: &Option<String>) -> bool {
    let Some(extra) = raw_extra else {
        return false;
    };
    let Some(doc) = parse_json(extra) else {
        return false;
    };
    let Some(obj) = doc.root().as_object() else {
        return false;
    };
    obj.iter().any(|(k, _)| k != "version")
}

fn choose_code_fence(code: &str) -> &'static str {
    if !code.contains("```") {
        "```"
    } else if !code.contains("````") {
        "````"
    } else {
        "~~~~~"
    }
}

fn emit_list_markdown(
    list_type: ListType,
    start: u32,
    items: &[ListItem],
    indent: usize,
    out: &mut String,
) {
    let mut num = start.max(1);
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 || !out.is_empty() {
            if !out.ends_with('\n') && !out.is_empty() {
                out.push('\n');
            }
        }
        for _ in 0..indent {
            out.push(' ');
        }
        match list_type {
            ListType::Bullet => out.push_str("- "),
            ListType::Number => {
                push_json_u64(out, num as u64);
                out.push_str(". ");
                num += 1;
            }
            ListType::Check => {
                if item.checked == Some(true) {
                    out.push_str("- [x] ");
                } else {
                    out.push_str("- [ ] ");
                }
            }
        }
        emit_inlines_markdown(&item.children, out);
        for nested in &item.nested {
            if let SpookyBlock::List {
                list_type: nlt,
                start: ns,
                items: nitems,
                ..
            } = nested
            {
                out.push('\n');
                emit_list_markdown(*nlt, *ns, nitems, indent + 2, out);
            }
        }
    }
}

fn emit_inlines_markdown(nodes: &[InlineNode], out: &mut String) {
    for node in nodes {
        match node {
            InlineNode::Text { text, format, .. } => {
                emit_formatted_text_markdown(text, *format, out);
            }
            InlineNode::Link {
                url,
                title,
                children,
                ..
            } => {
                out.push('[');
                emit_inlines_markdown(children, out);
                out.push_str("](");
                out.push_str(url);
                if let Some(t) = title {
                    if !t.is_empty() {
                        out.push_str(" \"");
                        out.push_str(&t.replace('"', "\\\""));
                        out.push('"');
                    }
                }
                out.push(')');
            }
            InlineNode::LineBreak => {
                out.push_str("  \n");
            }
            InlineNode::OpaqueInline { .. } => {}
        }
    }
}

fn emit_formatted_text_markdown(text: &str, format: u32, out: &mut String) {
    if text.is_empty() {
        return;
    }
    if (format & FORMAT_CODE) != 0 {
        let mut max_run = 0usize;
        let mut cur = 0usize;
        for b in text.bytes() {
            if b == b'`' {
                cur += 1;
                if cur > max_run {
                    max_run = cur;
                }
            } else {
                cur = 0;
            }
        }
        let ticks = max_run + 1;
        for _ in 0..ticks {
            out.push('`');
        }
        let pad = text.starts_with('`') || text.ends_with('`');
        if pad {
            out.push(' ');
        }
        out.push_str(text);
        if pad {
            out.push(' ');
        }
        for _ in 0..ticks {
            out.push('`');
        }
        return;
    }

    let bold = (format & FORMAT_BOLD) != 0;
    let italic = (format & FORMAT_ITALIC) != 0;
    let strike = (format & FORMAT_STRIKETHROUGH) != 0;
    let underline = (format & FORMAT_UNDERLINE) != 0;
    let sub = (format & FORMAT_SUBSCRIPT) != 0;
    let sup = (format & FORMAT_SUPERSCRIPT) != 0;

    if strike {
        out.push_str("~~");
    }
    if bold && italic {
        out.push_str("***");
    } else if bold {
        out.push_str("**");
    } else if italic {
        out.push('*');
    }
    if underline {
        out.push_str("<u>");
    }
    if sub {
        out.push_str("<sub>");
    }
    if sup {
        out.push_str("<sup>");
    }

    out.push_str(text);

    if sup {
        out.push_str("</sup>");
    }
    if sub {
        out.push_str("</sub>");
    }
    if underline {
        out.push_str("</u>");
    }
    if bold && italic {
        out.push_str("***");
    } else if bold {
        out.push_str("**");
    } else if italic {
        out.push('*');
    }
    if strike {
        out.push_str("~~");
    }
}

// ============================================================================
// 4. Markdown -> SpookyDocument (Pure-Rust GFM Parser + Card Anchor Restore)
// ============================================================================

/// Parses GFM Markdown into a `SpookyDocument`, restoring any `<!-- spooky-card:ID -->`
/// anchors from `preserved_cards` back into their exact original Ghost card nodes.
pub fn markdown_to_document(markdown: &str, preserved_cards: &[PreservedCard]) -> SpookyDocument {
    let normalized: Cow<'_, str> = if simd::find_byte(markdown.as_bytes(), b'\r').is_some() {
        Cow::Owned(markdown.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(markdown)
    };
    let sorted_cards: Vec<(&str, &PreservedCard)> = if preserved_cards.len() > 8 {
        let mut v: Vec<(&str, &PreservedCard)> =
            preserved_cards.iter().map(|c| (c.id.as_str(), c)).collect();
        for idx in 1..v.len() {
            let mut j = idx;
            while j > 0 && v[j - 1].0 > v[j].0 {
                v.swap(j - 1, j);
                j -= 1;
            }
        }
        v
    } else {
        Vec::new()
    };

    let bytes = normalized.as_bytes();
    let mut lines: Vec<&str> = Vec::with_capacity((bytes.len() / 48).max(8));
    let mut start = 0usize;
    while let Some(rel) = simd::find_byte(&bytes[start..], b'\n') {
        lines.push(&normalized[start..start + rel]);
        start += rel + 1;
    }
    lines.push(&normalized[start..]);

    let mut blocks: Vec<SpookyBlock> = Vec::with_capacity(lines.len() / 2);
    let mut i = 0usize;

    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();

        if trimmed.is_empty() {
            i += 1;
            continue;
        }

        // 1. Standalone preserved card anchor: `<!-- spooky-card:ID -->`
        if let Some(card_id) = parse_card_anchor(trimmed) {
            let found = if !sorted_cards.is_empty() {
                sorted_cards
                    .binary_search_by_key(&card_id, |&(k, _)| k)
                    .ok()
                    .map(|idx| sorted_cards[idx].1)
            } else {
                preserved_cards.iter().find(|c| c.id == card_id)
            };
            if let Some(card) = found {
                if let Some(parsed) = parse_json(&card.raw_json) {
                    if let Ok(block) = parse_lexical_block(parsed.root()) {
                        blocks.push(block);
                        i += 1;
                        continue;
                    }
                }
                blocks.push(SpookyBlock::OpaqueCard {
                    node_type: card.card_type.clone(),
                    raw_json: card.raw_json.clone(),
                });
                i += 1;
                continue;
            }
            // Unknown card anchor: keep as HTML comment card so nothing is silently dropped.
            blocks.push(SpookyBlock::Html {
                html: trimmed.to_string(),
                visibility_json: None,
                raw_extra: None,
            });
            i += 1;
            continue;
        }

        // 2. Fenced code block (```lang or ~~~lang)
        if let Some((fence_ch, fence_len, lang)) = parse_fence_open(trimmed) {
            let mut code_lines: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() && !is_fence_close(lines[i].trim(), fence_ch, fence_len) {
                code_lines.push(lines[i]);
                i += 1;
            }
            if i < lines.len() {
                i += 1;
            }
            blocks.push(SpookyBlock::CodeBlock {
                code: code_lines.join("\n"),
                language: if lang.is_empty() {
                    None
                } else {
                    Some(lang.to_string())
                },
                caption: None,
                raw_extra: None,
            });
            continue;
        }

        // 3. Horizontal rule (---, ***, ___)
        if is_horizontal_rule(trimmed) {
            blocks.push(SpookyBlock::HorizontalRule);
            i += 1;
            continue;
        }

        // 4. ATX Heading (# to ######)
        if let Some((level, content)) = parse_atx_heading(trimmed) {
            blocks.push(SpookyBlock::Heading {
                level,
                children: parse_inline_markdown(content),
                raw_meta: None,
            });
            i += 1;
            continue;
        }

        // 5. Blockquote (> ...)
        if trimmed.starts_with('>') {
            let mut quote_lines: Vec<&str> = Vec::new();
            while i < lines.len() {
                let qt = lines[i].trim();
                if let Some(rest) = qt.strip_prefix('>') {
                    quote_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
                    i += 1;
                } else {
                    break;
                }
            }
            let joined = quote_lines.join("\n");
            let mut children = Vec::new();
            for (li, qline) in joined.split('\n').enumerate() {
                if li > 0 {
                    children.push(InlineNode::LineBreak);
                }
                children.extend(parse_inline_markdown(qline));
            }
            blocks.push(SpookyBlock::Quote {
                children,
                raw_meta: None,
            });
            continue;
        }

        // 6. GFM Table
        if i + 1 < lines.len() && is_gfm_table_start(trimmed, lines[i + 1]) {
            let headers = split_table_row(trimmed);
            let aligns = parse_table_alignments(lines[i + 1]).unwrap_or_default();
            i += 2;
            let mut rows: Vec<Vec<String>> = Vec::new();
            while i < lines.len() {
                let rt = lines[i].trim();
                if rt.is_empty() || !rt.contains('|') {
                    break;
                }
                if !rt.starts_with('|')
                    && (parse_atx_heading(rt).is_some()
                        || parse_fence_open(rt).is_some()
                        || rt.starts_with('>')
                        || parse_list_marker(lines[i]).is_some())
                {
                    break;
                }
                rows.push(split_table_row(rt));
                i += 1;
            }
            let table_html = render_gfm_table_html(&headers, &aligns, &rows);
            blocks.push(SpookyBlock::Html {
                html: table_html,
                visibility_json: None,
                raw_extra: None,
            });
            continue;
        }

        // 7. Lists (bullet, numbered, task/check, including nested indentation)
        if parse_list_marker(line).is_some() {
            let base_indent = leading_spaces(line);
            let (list_block, next_i) = parse_list_block(&lines, i, base_indent);
            blocks.push(list_block);
            i = next_i;
            continue;
        }

        // 8. Standalone image paragraph `![alt](url)`
        if let Some((alt, url, title)) = parse_standalone_image(trimmed) {
            if is_safe_url(&url) {
                blocks.push(SpookyBlock::Image {
                    src: url,
                    alt: Some(alt),
                    title,
                    caption: None,
                    width: None,
                    height: None,
                    card_width: None,
                    href: None,
                    raw_extra: None,
                });
                i += 1;
                continue;
            }
        }

        // 9. Paragraph (coalesce contiguous plain lines)
        let mut para_lines: Vec<(&str, bool)> = Vec::new();
        while i < lines.len() {
            let raw_l = lines[i];
            let t = raw_l.trim();
            if t.is_empty()
                || parse_card_anchor(t).is_some()
                || parse_fence_open(t).is_some()
                || parse_atx_heading(t).is_some()
                || t.starts_with('>')
                || parse_list_marker(raw_l).is_some()
                || is_horizontal_rule(t)
                || (i + 1 < lines.len() && is_gfm_table_start(t, lines[i + 1]))
            {
                break;
            }
            let hard_break = raw_l.ends_with("  ") || t.ends_with('\\');
            let clean = if let Some(stripped) = t.strip_suffix('\\') {
                stripped
            } else {
                t
            };
            para_lines.push((clean, hard_break));
            i += 1;
        }

        let mut children = Vec::new();
        let mut buf = String::new();
        for (idx, &(pl, hard_break)) in para_lines.iter().enumerate() {
            if !buf.is_empty() {
                buf.push(' ');
            }
            buf.push_str(pl);
            if hard_break && idx + 1 < para_lines.len() {
                children.extend(parse_inline_markdown(&buf));
                buf.clear();
                children.push(InlineNode::LineBreak);
            }
        }
        if !buf.is_empty() {
            children.extend(parse_inline_markdown(&buf));
        }
        blocks.push(SpookyBlock::Paragraph {
            children,
            raw_meta: None,
        });
    }

    SpookyDocument {
        version: 1,
        blocks,
        root_meta: None,
    }
}

fn parse_card_anchor(trimmed: &str) -> Option<&str> {
    let rest = trimmed.strip_prefix("<!--")?.trim();
    let rest = rest.strip_suffix("-->")?.trim();
    let id = rest.strip_prefix("spooky-card:")?.trim();
    if !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Some(id)
    } else {
        None
    }
}

fn parse_fence_open(trimmed: &str) -> Option<(u8, usize, &str)> {
    let bytes = trimmed.as_bytes();
    let first = *bytes.first()?;
    if first != b'`' && first != b'~' {
        return None;
    }
    let mut len = 0usize;
    while len < bytes.len() && bytes[len] == first {
        len += 1;
    }
    if len < 3 {
        return None;
    }
    let info = trimmed[len..].trim();
    // Backtick info strings cannot contain backticks (otherwise it's an inline code span).
    if first == b'`' && info.contains('`') {
        return None;
    }
    let lang = info.split_whitespace().next().unwrap_or("");
    Some((first, len, lang))
}

fn is_fence_close(trimmed: &str, ch: u8, min_len: usize) -> bool {
    let bytes = trimmed.as_bytes();
    bytes.len() >= min_len && bytes.iter().all(|&b| b == ch)
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    let mut ch = 0u8;
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == b' ' || b == b'\t' {
            continue;
        }
        if b != b'-' && b != b'*' && b != b'_' {
            return false;
        }
        if ch == 0 {
            ch = b;
        } else if ch != b {
            return false;
        }
        count += 1;
    }
    count >= 3
}

fn parse_atx_heading(trimmed: &str) -> Option<(u8, &str)> {
    let bytes = trimmed.as_bytes();
    let mut hashes = 0usize;
    while hashes < bytes.len() && bytes[hashes] == b'#' {
        hashes += 1;
    }
    if hashes == 0 || hashes > 6 || hashes >= bytes.len() || bytes[hashes] != b' ' {
        return None;
    }
    let mut content = trimmed[hashes + 1..].trim();
    // Strip optional closing hashes
    if let Some(stripped) = content.trim_end_matches('#').strip_suffix(' ') {
        content = stripped.trim_end();
    } else if content.bytes().all(|b| b == b'#') {
        content = "";
    }
    if content.is_empty() {
        return None;
    }
    Some((hashes as u8, content))
}

fn leading_spaces(line: &str) -> usize {
    let mut n = 0usize;
    for b in line.bytes() {
        match b {
            b' ' => n += 1,
            b'\t' => n += 2,
            _ => break,
        }
    }
    n
}

struct ListMarker<'a> {
    list_type: ListType,
    start: u32,
    checked: Option<bool>,
    content: &'a str,
}

fn parse_list_marker(line: &str) -> Option<ListMarker<'_>> {
    let trimmed = line.trim_start_matches([' ', '\t']);
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && (bytes[0] == b'-' || bytes[0] == b'*' || bytes[0] == b'+') && bytes[1] == b' ' {
        let rest = &trimmed[2..];
        if let Some(after) = rest.strip_prefix("[x] ").or_else(|| rest.strip_prefix("[X] ")) {
            return Some(ListMarker {
                list_type: ListType::Check,
                start: 1,
                checked: Some(true),
                content: after,
            });
        }
        if let Some(after) = rest.strip_prefix("[ ] ") {
            return Some(ListMarker {
                list_type: ListType::Check,
                start: 1,
                checked: Some(false),
                content: after,
            });
        }
        return Some(ListMarker {
            list_type: ListType::Bullet,
            start: 1,
            checked: None,
            content: rest,
        });
    }
    // Ordered list: `1. item`
    let mut d = 0usize;
    while d < bytes.len() && bytes[d].is_ascii_digit() {
        d += 1;
    }
    if d > 0 && d + 2 <= bytes.len() && bytes[d] == b'.' && bytes[d + 1] == b' ' {
        let start = trimmed[..d].parse::<u32>().unwrap_or(1);
        return Some(ListMarker {
            list_type: ListType::Number,
            start,
            checked: None,
            content: &trimmed[d + 2..],
        });
    }
    None
}

fn parse_list_block(lines: &[&str], start_idx: usize, base_indent: usize) -> (SpookyBlock, usize) {
    let first_marker = parse_list_marker(lines[start_idx]).unwrap();
    let list_type = first_marker.list_type;
    let start = first_marker.start;
    let mut items: Vec<ListItem> = Vec::new();
    let mut i = start_idx;
    let mut val_counter = start;

    while i < lines.len() {
        let line = lines[i];
        if line.trim().is_empty() {
            break;
        }
        let indent = leading_spaces(line);
        if indent < base_indent {
            break;
        }
        if indent > base_indent {
            if parse_list_marker(line).is_some() {
                let (nested, next_i) = parse_list_block(lines, i, indent);
                if let Some(last) = items.last_mut() {
                    last.nested.push(nested);
                }
                i = next_i;
                continue;
            } else {
                break;
            }
        }
        let Some(marker) = parse_list_marker(line) else {
            break;
        };
        if marker.list_type != list_type {
            break;
        }
        items.push(ListItem {
            value: val_counter,
            checked: marker.checked,
            children: parse_inline_markdown(marker.content),
            nested: Vec::new(),
            raw_meta: None,
        });
        val_counter += 1;
        i += 1;
    }

    (
        SpookyBlock::List {
            list_type,
            start,
            items,
            raw_meta: None,
        },
        i,
    )
}

fn parse_standalone_image(trimmed: &str) -> Option<(String, String, Option<String>)> {
    let rest = trimmed.strip_prefix("![")?;
    let close_bracket = rest.find("](")?;
    let alt = &rest[..close_bracket];
    let after = &rest[close_bracket + 2..];
    let inner = after.strip_suffix(')')?;
    if inner.contains(')') {
        return None;
    }
    let (url, title) = split_link_dest_and_title(inner)?;
    Some((alt.to_string(), url, title))
}

fn split_link_dest_and_title(inner: &str) -> Option<(String, Option<String>)> {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(space) = trimmed.find(|c: char| c.is_ascii_whitespace()) {
        let url = trimmed[..space].trim();
        let rest = trimmed[space..].trim();
        if rest.len() >= 2 && rest.starts_with('"') && rest.ends_with('"') {
            let title = rest[1..rest.len() - 1].replace("\\\"", "\"");
            return Some((url.to_string(), Some(title)));
        }
        if rest.is_empty() {
            return Some((url.to_string(), None));
        }
        return None;
    }
    Some((trimmed.to_string(), None))
}

fn split_table_row(line: &str) -> Vec<String> {
    let mut trimmed = line.trim();
    if let Some(s) = trimmed.strip_prefix('|') {
        trimmed = s;
    }
    if let Some(s) = trimmed.strip_suffix('|') {
        trimmed = s;
    }
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut escaped = false;
    for ch in trimmed.chars() {
        if escaped {
            cur.push(ch);
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == '|' {
            cells.push(cur.trim().to_string());
            cur.clear();
            continue;
        }
        cur.push(ch);
    }
    cells.push(cur.trim().to_string());
    cells
}

#[derive(Clone, Copy)]
enum ColAlign {
    None,
    Left,
    Center,
    Right,
}

fn parse_table_alignments(line: &str) -> Option<Vec<ColAlign>> {
    let trimmed = line.trim();
    if !trimmed.contains('|') {
        return None;
    }
    let cells = split_table_row(trimmed);
    if cells.is_empty() {
        return None;
    }
    let mut aligns = Vec::with_capacity(cells.len());
    for cell in &cells {
        let c = cell.trim();
        let left = c.starts_with(':');
        let right = c.ends_with(':');
        let dashes = c
            .strip_prefix(':')
            .unwrap_or(c)
            .strip_suffix(':')
            .unwrap_or(c.strip_prefix(':').unwrap_or(c));
        if dashes.len() < 3 || !dashes.bytes().all(|b| b == b'-') {
            return None;
        }
        aligns.push(match (left, right) {
            (true, true) => ColAlign::Center,
            (false, true) => ColAlign::Right,
            (true, false) => ColAlign::Left,
            (false, false) => ColAlign::None,
        });
    }
    Some(aligns)
}

fn is_gfm_table_start(line: &str, next_line: &str) -> bool {
    line.contains('|') && parse_table_alignments(next_line).is_some()
}

fn render_gfm_table_html(headers: &[String], aligns: &[ColAlign], rows: &[Vec<String>]) -> String {
    let mut out = String::with_capacity(256);
    out.push_str("<table><thead><tr>");
    for (idx, h) in headers.iter().enumerate() {
        out.push_str("<th");
        push_align_attr(aligns.get(idx).copied().unwrap_or(ColAlign::None), &mut out);
        out.push('>');
        render_inlines_to_html(&parse_inline_markdown(h), &mut out);
        out.push_str("</th>");
    }
    out.push_str("</tr></thead>");
    if !rows.is_empty() {
        out.push_str("<tbody>");
        for row in rows {
            out.push_str("<tr>");
            for idx in 0..headers.len() {
                out.push_str("<td");
                push_align_attr(aligns.get(idx).copied().unwrap_or(ColAlign::None), &mut out);
                out.push('>');
                let cell = row.get(idx).map(|s| s.as_str()).unwrap_or("");
                render_inlines_to_html(&parse_inline_markdown(cell), &mut out);
                out.push_str("</td>");
            }
            out.push_str("</tr>");
        }
        out.push_str("</tbody>");
    }
    out.push_str("</table>");
    out
}

fn push_align_attr(align: ColAlign, out: &mut String) {
    match align {
        ColAlign::Left => out.push_str(" style=\"text-align:left\""),
        ColAlign::Center => out.push_str(" style=\"text-align:center\""),
        ColAlign::Right => out.push_str(" style=\"text-align:right\""),
        ColAlign::None => {}
    }
}

fn render_inlines_to_html(nodes: &[InlineNode], out: &mut String) {
    for node in nodes {
        match node {
            InlineNode::Text { text, format, .. } => {
                let f = *format;
                if (f & FORMAT_CODE) != 0 {
                    out.push_str("<code>");
                    escape_html_basic(text, out);
                    out.push_str("</code>");
                } else {
                    if (f & FORMAT_BOLD) != 0 {
                        out.push_str("<strong>");
                    }
                    if (f & FORMAT_ITALIC) != 0 {
                        out.push_str("<em>");
                    }
                    if (f & FORMAT_STRIKETHROUGH) != 0 {
                        out.push_str("<s>");
                    }
                    escape_html_basic(text, out);
                    if (f & FORMAT_STRIKETHROUGH) != 0 {
                        out.push_str("</s>");
                    }
                    if (f & FORMAT_ITALIC) != 0 {
                        out.push_str("</em>");
                    }
                    if (f & FORMAT_BOLD) != 0 {
                        out.push_str("</strong>");
                    }
                }
            }
            InlineNode::Link { url, children, .. } => {
                if is_safe_url(url) {
                    out.push_str("<a href=\"");
                    escape_html_attr(url, out);
                    out.push_str("\">");
                    render_inlines_to_html(children, out);
                    out.push_str("</a>");
                } else {
                    render_inlines_to_html(children, out);
                }
            }
            InlineNode::LineBreak => out.push_str("<br>"),
            InlineNode::OpaqueInline { .. } => {}
        }
    }
}

/// Pure-Rust inline Markdown parser producing `Vec<InlineNode>` with Ghost Lexical format bitmasks.
fn parse_inline_markdown(input: &str) -> Vec<InlineNode> {
    let mut out = Vec::new();
    parse_inline_with_format(input, 0, &mut out);
    out
}

fn push_text_node(out: &mut Vec<InlineNode>, text: &str, format: u32) {
    if text.is_empty() {
        return;
    }
    if let Some(InlineNode::Text {
        text: prev,
        format: prev_fmt,
        style,
        mode,
        detail,
        node_type,
        raw_extra,
    }) = out.last_mut()
    {
        if *prev_fmt == format
            && style.is_empty()
            && mode == "normal"
            && *detail == 0
            && node_type.is_none()
            && raw_extra.is_none()
        {
            prev.push_str(text);
            return;
        }
    }
    out.push(InlineNode::formatted_text(text, format));
}

fn parse_inline_with_format(input: &str, base_fmt: u32, out: &mut Vec<InlineNode>) {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let Some(first) = simd::find_md_inline_special(bytes) else {
        if !input.is_empty() {
            push_text_node(out, input, base_fmt);
        }
        return;
    };
    let mut i = first;
    let mut plain_start = 0usize;

    let flush = |start: usize, end: usize, out: &mut Vec<InlineNode>| {
        if end > start {
            push_text_node(out, &input[start..end], base_fmt);
        }
    };

    while i < n {
        let b = bytes[i];

        // Backslash escape of ASCII punctuation
        if b == b'\\' && i + 1 < n && bytes[i + 1].is_ascii_punctuation() {
            flush(plain_start, i, out);
            push_text_node(out, &input[i + 1..i + 2], base_fmt);
            i += 2;
            plain_start = i;
            continue;
        }

        // CommonMark inline code span (single or multi-backtick)
        if b == b'`' {
            let mut open_len = 0usize;
            while i + open_len < n && bytes[i + open_len] == b'`' {
                open_len += 1;
            }
            let mut j = i + open_len;
            let mut found_close = None;
            while j < n {
                if bytes[j] != b'`' {
                    j += 1;
                    continue;
                }
                let mut run_len = 0usize;
                while j + run_len < n && bytes[j + run_len] == b'`' {
                    run_len += 1;
                }
                if run_len == open_len {
                    found_close = Some(j);
                    break;
                }
                j += run_len;
            }
            if let Some(close_pos) = found_close {
                flush(plain_start, i, out);
                let mut code = input[i + open_len..close_pos].replace('\n', " ");
                if code.len() >= 2
                    && code.starts_with(' ')
                    && code.ends_with(' ')
                    && code.bytes().any(|c| c != b' ')
                {
                    code = code[1..code.len() - 1].to_string();
                }
                push_text_node(out, &code, base_fmt | FORMAT_CODE);
                i = close_pos + open_len;
                plain_start = i;
                continue;
            }
            i += open_len;
            continue;
        }

        // Links: `[label](url)` or `[label](url "title")`
        if b == b'[' {
            if let Some((label, url, title, end_pos)) = parse_inline_link(input, i) {
                flush(plain_start, i, out);
                let mut link_children = Vec::new();
                parse_inline_with_format(label, base_fmt, &mut link_children);
                if is_safe_url(&url) {
                    out.push(InlineNode::Link {
                        url,
                        rel: None,
                        target: None,
                        title,
                        children: link_children,
                        raw_extra: None,
                    });
                } else {
                    out.extend(link_children);
                }
                i = end_pos;
                plain_start = i;
                continue;
            }
        }

        // Bold + Italic `***...***`
        if b == b'*' && i + 2 < n && bytes[i + 1] == b'*' && bytes[i + 2] == b'*' {
            if let Some(close) = find_closing_delim(input, i + 3, "***") {
                if close > i + 3 {
                    flush(plain_start, i, out);
                    parse_inline_with_format(
                        &input[i + 3..close],
                        base_fmt | FORMAT_BOLD | FORMAT_ITALIC,
                        out,
                    );
                    i = close + 3;
                    plain_start = i;
                    continue;
                }
            }
        }

        // Bold `**...**` or `__...__`
        if (b == b'*' || b == b'_') && i + 1 < n && bytes[i + 1] == b {
            let delim = if b == b'*' { "**" } else { "__" };
            if let Some(close) = find_closing_delim(input, i + 2, delim) {
                if close > i + 2 {
                    flush(plain_start, i, out);
                    parse_inline_with_format(&input[i + 2..close], base_fmt | FORMAT_BOLD, out);
                    i = close + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // Strikethrough `~~...~~`
        if b == b'~' && i + 1 < n && bytes[i + 1] == b'~' {
            if let Some(close) = find_closing_delim(input, i + 2, "~~") {
                if close > i + 2 {
                    flush(plain_start, i, out);
                    parse_inline_with_format(
                        &input[i + 2..close],
                        base_fmt | FORMAT_STRIKETHROUGH,
                        out,
                    );
                    i = close + 2;
                    plain_start = i;
                    continue;
                }
            }
        }

        // Italic `*...*` or `_..._`
        if b == b'*' || b == b'_' {
            // Avoid intraword underscore emphasis like `foo_bar_baz`
            let prev_alnum = i > 0 && bytes[i - 1].is_ascii_alphanumeric();
            let valid_open = !(b == b'_' && prev_alnum)
                && i + 1 < n
                && !bytes[i + 1].is_ascii_whitespace()
                && bytes[i + 1] != b;
            if valid_open {
                if let Some(close) = find_single_emph_close(input, i + 1, b) {
                    if close > i + 1 {
                        flush(plain_start, i, out);
                        parse_inline_with_format(
                            &input[i + 1..close],
                            base_fmt | FORMAT_ITALIC,
                            out,
                        );
                        i = close + 1;
                        plain_start = i;
                        continue;
                    }
                }
            }
        }

        // Inline HTML tags `<u>`, `<sub>`, `<sup>` emitted by `document_to_markdown`
        if b == b'<' {
            if let Some((tag, fmt, inner, end_pos)) = parse_inline_html_format(input, i) {
                let _ = tag;
                flush(plain_start, i, out);
                parse_inline_with_format(inner, base_fmt | fmt, out);
                i = end_pos;
                plain_start = i;
                continue;
            }
        }

        match simd::find_md_inline_special(&bytes[i + 1..]) {
            Some(rel) => i += 1 + rel,
            None => break,
        }
    }

    flush(plain_start, n, out);
}

fn parse_inline_link(input: &str, start: usize) -> Option<(&str, String, Option<String>, usize)> {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = start + 1;
    let mut depth = 1usize;
    while i < n && depth > 0 {
        match bytes[i] {
            b'\\' if i + 1 < n => i += 2,
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
                i += 1;
            }
            _ => i += 1,
        }
    }
    if depth != 0 || i + 1 >= n || bytes[i + 1] != b'(' {
        return None;
    }
    let label = &input[start + 1..i];
    if label.is_empty() {
        return None;
    }
    let url_start = i + 2;
    let mut j = url_start;
    let mut paren_depth = 1usize;
    while j < n && paren_depth > 0 {
        match bytes[j] {
            b'\\' if j + 1 < n => j += 2,
            b'(' => {
                paren_depth += 1;
                j += 1;
            }
            b')' => {
                paren_depth -= 1;
                if paren_depth == 0 {
                    break;
                }
                j += 1;
            }
            _ => j += 1,
        }
    }
    if paren_depth != 0 {
        return None;
    }
    let dest_inner = &input[url_start..j];
    let (url, title) = split_link_dest_and_title(dest_inner)?;
    Some((label, url, title, j + 1))
}

fn find_closing_delim(input: &str, from: usize, delim: &str) -> Option<usize> {
    let rel = input[from..].find(delim)?;
    Some(from + rel)
}

fn find_single_emph_close(input: &str, from: usize, ch: u8) -> Option<usize> {
    let bytes = input.as_bytes();
    let n = bytes.len();
    let mut i = from;
    while i < n {
        if bytes[i] == b'\\' && i + 1 < n {
            i += 2;
            continue;
        }
        if bytes[i] == ch {
            if i + 1 < n && bytes[i + 1] == ch {
                i += 2;
                continue;
            }
            let next_alnum = i + 1 < n && bytes[i + 1].is_ascii_alphanumeric();
            if !(ch == b'_' && next_alnum) && i > from && !bytes[i - 1].is_ascii_whitespace() {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

fn parse_inline_html_format(input: &str, start: usize) -> Option<(&'static str, u32, &str, usize)> {
    let rest = &input[start..];
    for &(open, close, fmt) in &[
        ("<u>", "</u>", FORMAT_UNDERLINE),
        ("<sub>", "</sub>", FORMAT_SUBSCRIPT),
        ("<sup>", "</sup>", FORMAT_SUPERSCRIPT),
    ] {
        if let Some(after_open) = rest.strip_prefix(open) {
            if let Some(end_rel) = after_open.find(close) {
                let inner = &after_open[..end_rel];
                return Some((open, fmt, inner, start + open.len() + end_rel + close.len()));
            }
        }
    }
    None
}

/// Validates URL safety (rejects `javascript:`, `vbscript:`, `data:`, etc.).
pub fn is_safe_url(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('/')
        || trimmed.starts_with('#')
        || trimmed.starts_with("__GHOST_URL__")
    {
        return true;
    }
    let bytes = trimmed.as_bytes();
    if !bytes[0].is_ascii_alphabetic() {
        return true;
    }
    let mut i = 1usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b':' {
            let scheme = &trimmed[..i];
            return scheme.eq_ignore_ascii_case("http")
                || scheme.eq_ignore_ascii_case("https")
                || scheme.eq_ignore_ascii_case("mailto")
                || scheme.eq_ignore_ascii_case("tel");
        }
        if !(b.is_ascii_alphanumeric() || b == b'+' || b == b'.' || b == b'-') {
            return true;
        }
        i += 1;
    }
    true
}

// ============================================================================
// 5. HTML <-> Document, Render HTML, URL Rewriting, Media Extraction, Bundle
// ============================================================================

/// Converts HTML into a structured `SpookyDocument`.
pub fn html_to_document(html: &str) -> SpookyDocument {
    let lexical = lexical_from_html(html);
    parse_lexical_document(&lexical).unwrap_or_else(|_| SpookyDocument {
        version: 1,
        blocks: vec![SpookyBlock::Html {
            html: html.to_string(),
            visibility_json: None,
            raw_extra: None,
        }],
        root_meta: None,
    })
}

/// Renders a `SpookyDocument` to Ghost 6.80 HTML + non-fatal per-block errors.
pub fn render_document_html(doc: &SpookyDocument, site_url: &str) -> RenderHtmlResult {
    let lexical = serialize_lexical_document(doc);
    split_render_lexical_output(&render_lexical_full(&lexical, site_url))
}

fn split_render_lexical_output(raw: &str) -> RenderHtmlResult {
    if let Some(html) = raw.strip_prefix("[]\n") {
        return RenderHtmlResult {
            html: html.to_string(),
            errors: Vec::new(),
        };
    }
    let Some(nl) = raw.find('\n') else {
        return RenderHtmlResult {
            html: raw.to_string(),
            errors: Vec::new(),
        };
    };
    let mut errors = Vec::new();
    if let Some(doc) = parse_json(&raw[..nl]) {
        if let Some(arr) = doc.root().as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    errors.push(s.to_string());
                }
            }
        }
    }
    RenderHtmlResult {
        html: raw[nl + 1..].to_string(),
        errors,
    }
}

/// Canonical site URL -> `__GHOST_URL__` rewriter matching `src/api/admin/http.ts`'s `toStoredUrl`
/// (whole-origin matches only: next char must NOT be in `[A-Za-z0-9_.:-]`).
pub fn to_stored_url(site_url: &str, value: &str) -> String {
    let clean_origin = site_url.trim_end_matches('/');
    if clean_origin.is_empty() || !value.contains(clean_origin) {
        return value.to_string();
    }
    replace_whole_origin(value, clean_origin, "__GHOST_URL__").into_owned()
}

fn is_origin_continuation(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b':' || b == b'-'
}

fn replace_whole_origin<'a>(value: &'a str, from_prefix: &str, to_prefix: &str) -> Cow<'a, str> {
    if from_prefix.is_empty() || !value.contains(from_prefix) {
        return Cow::Borrowed(value);
    }
    let check_boundary =
        from_prefix.starts_with("http://") || from_prefix.starts_with("https://");
    let mut out = String::with_capacity(value.len());
    let bytes = value.as_bytes();
    let flen = from_prefix.len();
    let mut last = 0usize;
    let mut pos = 0usize;
    let mut replaced = false;

    while let Some(rel) = value[pos..].find(from_prefix) {
        let idx = pos + rel;
        let end = idx + flen;
        let boundary_ok = !check_boundary || end == bytes.len() || !is_origin_continuation(bytes[end]);
        if boundary_ok {
            out.push_str(&value[last..idx]);
            out.push_str(to_prefix);
            last = end;
            pos = end;
            replaced = true;
        } else {
            pos = idx + 1;
        }
    }
    if !replaced {
        return Cow::Borrowed(value);
    }
    out.push_str(&value[last..]);
    Cow::Owned(out)
}

/// Safely rewrites URL prefixes across all JSON string values in a Lexical JSON document
/// without ever corrupting JSON escaping.
pub fn rewrite_document_urls(
    lexical_json: &str,
    from_prefix: &str,
    to_prefix: &str,
) -> Result<String, String> {
    let doc = parse_json(lexical_json).ok_or_else(|| String::from("invalid Lexical JSON"))?;
    let clean_from = from_prefix.trim_end_matches('/');
    let clean_to = to_prefix.trim_end_matches('/');
    if clean_from.is_empty() || clean_from == clean_to {
        return Ok(doc.root().to_json_string());
    }
    let mut out = String::with_capacity(lexical_json.len());
    doc.root()
        .write_json_mapped_strings(&mut out, &mut |s| replace_whole_origin(s, clean_from, clean_to));
    Ok(out)
}

/// Extracts a deduplicated list (preserving first-seen order) of media URLs referenced
/// anywhere inside a Ghost Lexical JSON document.
pub fn extract_media_urls(lexical_json: &str) -> Result<Vec<String>, String> {
    let doc = parse_json(lexical_json).ok_or_else(|| String::from("invalid Lexical JSON"))?;
    let root = doc
        .root()
        .get("root")
        .filter(|v| v.is_object())
        .ok_or_else(|| String::from("not a Lexical document (root object missing)"))?;
    let mut out: Vec<String> = Vec::new();
    collect_media_from_node(root, &mut out);
    Ok(out)
}

fn push_media_url(url: &str, out: &mut Vec<String>) {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return;
    }
    if !out.iter().any(|u| u == trimmed) {
        out.push(trimmed.to_string());
    }
}

fn collect_media_from_node(node: JsonRef<'_, '_>, out: &mut Vec<String>) {
    if let Some(ntype) = node.get("type").and_then(|v| v.as_str()) {
        match ntype {
            "image" | "file" => {
                if let Some(src) = node.get("src").and_then(|v| v.as_str()) {
                    push_media_url(src, out);
                }
            }
            "gallery" => {
                if let Some(images) = node.get("images").and_then(|v| v.as_array()) {
                    for img in images {
                        if let Some(src) = img.get("src").and_then(|v| v.as_str()) {
                            push_media_url(src, out);
                        }
                    }
                }
            }
            "video" => {
                for key in &["src", "thumbnailSrc", "customThumbnailSrc"] {
                    if let Some(u) = node.get(key).and_then(|v| v.as_str()) {
                        push_media_url(u, out);
                    }
                }
            }
            "audio" => {
                for key in &["src", "thumbnailSrc"] {
                    if let Some(u) = node.get(key).and_then(|v| v.as_str()) {
                        push_media_url(u, out);
                    }
                }
            }
            "header" | "signup" => {
                if let Some(u) = node.get("backgroundImageSrc").and_then(|v| v.as_str()) {
                    push_media_url(u, out);
                }
            }
            "call-to-action" => {
                if let Some(u) = node.get("imageUrl").and_then(|v| v.as_str()) {
                    push_media_url(u, out);
                }
            }
            "product" => {
                if let Some(u) = node.get("productImageSrc").and_then(|v| v.as_str()) {
                    push_media_url(u, out);
                }
            }
            "bookmark" => {
                if let Some(meta) = node.get("metadata") {
                    for key in &["thumbnail", "icon"] {
                        if let Some(u) = meta.get(key).and_then(|v| v.as_str()) {
                            push_media_url(u, out);
                        }
                    }
                }
            }
            "html" => {
                if let Some(html) = node.get("html").and_then(|v| v.as_str()) {
                    extract_media_from_html_snippet(html, out);
                }
            }
            _ => {}
        }
    }

    if let Some(children) = node.get("children").and_then(|v| v.as_array()) {
        for child in children {
            collect_media_from_node(child, out);
        }
    }
}

fn extract_media_from_html_snippet(html: &str, out: &mut Vec<String>) {
    let bytes = html.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
    while i < n {
        let Some(rel) = simd::find_byte(&bytes[i..], b'<') else {
            break;
        };
        let lt = i + rel;
        let Some(gt_rel) = simd::find_byte(&bytes[lt + 1..], b'>') else {
            break;
        };
        let tag_inner = &html[lt + 1..lt + 1 + gt_rel];
        let trimmed = tag_inner.trim_start();
        let name_end = trimmed
            .bytes()
            .position(|b| !b.is_ascii_alphanumeric())
            .unwrap_or(trimmed.len());
        let name = &trimmed[..name_end];
        if name.eq_ignore_ascii_case("img")
            || name.eq_ignore_ascii_case("video")
            || name.eq_ignore_ascii_case("audio")
            || name.eq_ignore_ascii_case("source")
        {
            let attrs = &trimmed[name_end..];
            for attr_name in &["src", "poster"] {
                if let Some(val) = find_html_attr_value(attrs, attr_name) {
                    push_media_url(val, out);
                }
            }
        }
        i = lt + 1 + gt_rel + 1;
    }
}

fn find_html_attr_value<'a>(attrs: &'a str, target: &str) -> Option<&'a str> {
    let bytes = attrs.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;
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
        let name = &attrs[name_start..i];
        while i < n && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i < n && bytes[i] == b'=' {
            i += 1;
            while i < n && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < n && (bytes[i] == b'"' || bytes[i] == b'\'') {
                let q = bytes[i];
                let val_start = i + 1;
                if let Some(end_rel) = simd::find_byte(&bytes[val_start..], q) {
                    let val = &attrs[val_start..val_start + end_rel];
                    if name.eq_ignore_ascii_case(target) {
                        return Some(val);
                    }
                    i = val_start + end_rel + 1;
                    continue;
                }
                break;
            } else {
                let val_start = i;
                while i < n && !bytes[i].is_ascii_whitespace() {
                    i += 1;
                }
                if name.eq_ignore_ascii_case(target) {
                    return Some(&attrs[val_start..i]);
                }
            }
        }
    }
    None
}

/// Single-pass post content bundle pipeline (`lexical` | `markdown` | `html` ->
/// `{ lexical, html, plaintext, reading_time, media_urls, errors }`).
///
/// Parses the final Lexical JSON ONCE and runs BOTH `render_lexical_doc` and
/// `collect_media_from_node` on the same `JsonDoc` arena, plus fused `plaintext_and_reading_minutes`.
pub fn render_post_bundle(input: PostBundleInput) -> Result<RenderedPostBundle, String> {
    let clean_site_url = input.site_url.trim_end_matches('/');

    let (stored_lexical, raw_fallback_html) = if let Some(lex_in) = input.lexical {
        let needs_html_card_sanitize = input.sandbox && lex_in.contains("\"html\"");
        if needs_html_card_sanitize {
            let mut doc = parse_lexical_document(&lex_in)?;
            sanitize_doc_html_cards(&mut doc);
            let canonical = serialize_lexical_document(&doc);
            let stored_lex = if clean_site_url.is_empty() || !canonical.contains(clean_site_url) {
                canonical
            } else {
                rewrite_document_urls(&canonical, clean_site_url, "__GHOST_URL__")?
            };
            (stored_lex, None)
        } else {
            // Fast single-pass validation + optional URL rewrite without building/re-serializing SpookyDocument AST!
            let parsed = parse_json(&lex_in)
                .ok_or_else(|| String::from("invalid Lexical JSON"))?;
            let root = parsed
                .root()
                .get("root")
                .filter(|v| v.is_object())
                .ok_or_else(|| String::from("not a Lexical document (root missing)"))?;
            if root.get("type").and_then(|v| v.as_str()) != Some("root") {
                return Err(String::from("not a Lexical document (root.type != \"root\")"));
            }
            if root.get("children").and_then(|v| v.as_array()).is_none() {
                return Err(String::from("not a Lexical document (root.children missing)"));
            }
            if clean_site_url.is_empty() || !lex_in.contains(clean_site_url) {
                // Zero-copy reuse of `parsed` arena for BOTH HTML rendering AND media extraction!
                let mut html_out = String::with_capacity(lex_in.len() / 2);
                let mut errors = Vec::new();
                if let Err(msg) = render_lexical_doc(root, clean_site_url, &mut html_out, &mut errors) {
                    errors.push(String::from(msg));
                }
                let final_html = if input.sandbox {
                    sanitize_sandbox_html(&html_out)
                } else {
                    html_out
                };
                let (plaintext, reading_time) =
                    plaintext_and_reading_minutes(&final_html, input.additional_images);
                let stored_html = if clean_site_url.is_empty() || !final_html.contains(clean_site_url) {
                    final_html
                } else {
                    to_stored_url(clean_site_url, &final_html)
                };
                let mut media_urls = Vec::new();
                collect_media_from_node(root, &mut media_urls);
                return Ok(RenderedPostBundle {
                    lexical: lex_in,
                    html: stored_html,
                    plaintext,
                    reading_time,
                    media_urls,
                    errors,
                });
            }
            let mut stored_lex = String::with_capacity(lex_in.len());
            parsed.root().write_json_mapped_strings(&mut stored_lex, &mut |s| {
                replace_whole_origin(s, clean_site_url, "__GHOST_URL__")
            });
            (stored_lex, None)
        }
    } else if let Some(md_in) = input.markdown {
        let mut doc = markdown_to_document(&md_in, &[]);
        if input.sandbox {
            sanitize_doc_html_cards(&mut doc);
        }
        let canonical = serialize_lexical_document(&doc);
        let stored_lex = if clean_site_url.is_empty() || !canonical.contains(clean_site_url) {
            canonical
        } else {
            rewrite_document_urls(&canonical, clean_site_url, "__GHOST_URL__")?
        };
        (stored_lex, None)
    } else if let Some(html_in) = input.html {
        let clean_in = if input.sandbox {
            sanitize_sandbox_html(&html_in)
        } else {
            html_in
        };
        let stored_in = if clean_site_url.is_empty() || !clean_in.contains(clean_site_url) {
            clean_in.clone()
        } else {
            to_stored_url(clean_site_url, &clean_in)
        };
        let stored_lex = lexical_from_html(&stored_in);
        (stored_lex, Some(clean_in))
    } else {
        return Err(String::from(
            "PostBundleInput requires at least one of lexical, markdown, or html",
        ));
    };

    // Single-parse arena for BOTH `render_lexical_doc` AND `collect_media_from_node`!
    let mut html_out = String::with_capacity(stored_lexical.len() / 2);
    let mut errors: Vec<String> = Vec::new();
    let mut media_urls: Vec<String> = Vec::new();

    if let Some(doc) = parse_json(&stored_lexical) {
        if let Some(root) = doc.root().get("root").filter(|r| r.is_object()) {
            if let Err(msg) = render_lexical_doc(root, clean_site_url, &mut html_out, &mut errors) {
                errors.push(String::from(msg));
            }
            collect_media_from_node(root, &mut media_urls);
        } else {
            errors.push(String::from("not a Lexical document (root.children missing)"));
        }
    } else {
        errors.push(String::from("invalid JSON"));
    }

    let effective_html = if html_out.is_empty() {
        raw_fallback_html.unwrap_or_default()
    } else {
        html_out
    };
    let final_html = if input.sandbox {
        sanitize_sandbox_html(&effective_html)
    } else {
        effective_html
    };

    let (plaintext, reading_time) =
        plaintext_and_reading_minutes(&final_html, input.additional_images);
    let stored_html = if clean_site_url.is_empty() || !final_html.contains(clean_site_url) {
        final_html
    } else {
        to_stored_url(clean_site_url, &final_html)
    };

    Ok(RenderedPostBundle {
        lexical: stored_lexical,
        html: stored_html,
        plaintext,
        reading_time,
        media_urls,
        errors,
    })
}

fn sanitize_doc_html_cards(doc: &mut SpookyDocument) {
    for block in &mut doc.blocks {
        if let SpookyBlock::Html { html, .. } = block {
            *html = sanitize_sandbox_html(html);
        }
    }
}

// ============================================================================
// 6. Deterministic Block-Level 3-Way Merge (LCS / Diff3 on root.children)
// ============================================================================

/// Deterministic block-level 3-way merge of Ghost Lexical JSON documents.
///
/// - Disjoint edits across different blocks auto-merge cleanly (`MergeStatus::Merged`).
/// - Divergent edits to the same block or same insertion slot emit structured `MergeConflict`
///   hunks plus a best-effort merged preview (`MergeStatus::Conflict`).
pub fn merge_lexical_documents(
    base_json: &str,
    local_json: &str,
    remote_json: &str,
) -> Result<MergeResult, String> {
    let (base_blocks, base_root_meta, base_version) = extract_canonical_blocks(base_json)?;
    let (local_blocks, local_root_meta, _) = extract_canonical_blocks(local_json)?;
    let (remote_blocks, remote_root_meta, _) = extract_canonical_blocks(remote_json)?;

    let chosen_meta = if local_root_meta != base_root_meta {
        local_root_meta
    } else if remote_root_meta != base_root_meta {
        remote_root_meta
    } else {
        base_root_meta
    };

    // Fast paths
    if blocks_eq(&local_blocks, &remote_blocks) {
        let refs: Vec<&CanonicalBlock> = local_blocks.iter().collect();
        return Ok(MergeResult {
            status: MergeStatus::Merged,
            lexical: assemble_lexical_block_refs(&refs, chosen_meta.as_deref(), base_version),
            conflicts: Vec::new(),
        });
    }
    if blocks_eq(&local_blocks, &base_blocks) {
        let refs: Vec<&CanonicalBlock> = remote_blocks.iter().collect();
        return Ok(MergeResult {
            status: MergeStatus::Merged,
            lexical: assemble_lexical_block_refs(&refs, chosen_meta.as_deref(), base_version),
            conflicts: Vec::new(),
        });
    }
    if blocks_eq(&remote_blocks, &base_blocks) {
        let refs: Vec<&CanonicalBlock> = local_blocks.iter().collect();
        return Ok(MergeResult {
            status: MergeStatus::Merged,
            lexical: assemble_lexical_block_refs(&refs, chosen_meta.as_deref(), base_version),
            conflicts: Vec::new(),
        });
    }

    // Build exact diff hunks from `base` -> `local` and `base` -> `remote` via O((N+M)·D) Myers diff.
    let local_hunks = diff_hunks(&base_blocks, &local_blocks);
    let remote_hunks = diff_hunks(&base_blocks, &remote_blocks);

    let mut merged: Vec<&CanonicalBlock> =
        Vec::with_capacity(local_blocks.len().max(remote_blocks.len()));
    let mut conflicts: Vec<MergeConflict> = Vec::new();

    let mut b_pos = 0usize;
    let mut li = 0usize;
    let mut ri = 0usize;

    while li < local_hunks.len() || ri < remote_hunks.len() {
        let next_b = match (local_hunks.get(li), remote_hunks.get(ri)) {
            (Some(lh), Some(rh)) => lh.b_start.min(rh.b_start),
            (Some(lh), None) => lh.b_start,
            (None, Some(rh)) => rh.b_start,
            (None, None) => break,
        };

        // Reference untouched base blocks before the next hunk (zero clones!).
        if next_b > b_pos {
            merged.extend(base_blocks[b_pos..next_b].iter());
            b_pos = next_b;
        }

        // Case 1: Only local has a hunk starting at `b_pos` and it does not overlap the next remote hunk.
        if li < local_hunks.len()
            && local_hunks[li].b_start == b_pos
            && (ri >= remote_hunks.len() || !hunks_overlap(&local_hunks[li], &remote_hunks[ri]))
        {
            let lh = &local_hunks[li];
            merged.extend(local_blocks[lh.s_start..lh.s_end].iter());
            b_pos = lh.b_end;
            li += 1;
            continue;
        }

        // Case 2: Only remote has a hunk starting at `b_pos` and it does not overlap the next local hunk.
        if ri < remote_hunks.len()
            && remote_hunks[ri].b_start == b_pos
            && (li >= local_hunks.len() || !hunks_overlap(&remote_hunks[ri], &local_hunks[li]))
        {
            let rh = &remote_hunks[ri];
            merged.extend(remote_blocks[rh.s_start..rh.s_end].iter());
            b_pos = rh.b_end;
            ri += 1;
            continue;
        }

        // Case 3: Overlapping cluster of local + remote hunks.
        let cluster_b_start = b_pos;
        let mut cluster_b_end = b_pos;
        let li_start = li;
        let ri_start = ri;

        if li < local_hunks.len() && local_hunks[li].b_start == b_pos {
            cluster_b_end = cluster_b_end.max(local_hunks[li].b_end);
            li += 1;
        }
        if ri < remote_hunks.len() && remote_hunks[ri].b_start == b_pos {
            cluster_b_end = cluster_b_end.max(remote_hunks[ri].b_end);
            ri += 1;
        }

        loop {
            let mut grew = false;
            while li < local_hunks.len()
                && hunk_overlaps_span(&local_hunks[li], cluster_b_start, cluster_b_end)
            {
                cluster_b_end = cluster_b_end.max(local_hunks[li].b_end);
                li += 1;
                grew = true;
            }
            while ri < remote_hunks.len()
                && hunk_overlaps_span(&remote_hunks[ri], cluster_b_start, cluster_b_end)
            {
                cluster_b_end = cluster_b_end.max(remote_hunks[ri].b_end);
                ri += 1;
                grew = true;
            }
            if !grew {
                break;
            }
        }

        let b_seg: Vec<&CanonicalBlock> = base_blocks[cluster_b_start..cluster_b_end].iter().collect();
        let l_seg = reconstruct_side_span_refs(
            &base_blocks,
            &local_blocks,
            &local_hunks[li_start..li],
            cluster_b_start,
            cluster_b_end,
        );
        let r_seg = reconstruct_side_span_refs(
            &base_blocks,
            &remote_blocks,
            &remote_hunks[ri_start..ri],
            cluster_b_start,
            cluster_b_end,
        );

        if block_refs_eq(&l_seg, &r_seg) {
            merged.extend_from_slice(&l_seg);
        } else {
            conflicts.push(MergeConflict {
                index: merged.len(),
                base_json: block_refs_to_json_repr(&b_seg),
                local_json: block_refs_to_json_repr(&l_seg),
                remote_json: block_refs_to_json_repr(&r_seg),
            });
            merged.extend_from_slice(&l_seg);
        }

        b_pos = cluster_b_end;
    }

    if b_pos < base_blocks.len() {
        merged.extend(base_blocks[b_pos..].iter());
    }

    let status = if conflicts.is_empty() {
        MergeStatus::Merged
    } else {
        MergeStatus::Conflict
    };

    Ok(MergeResult {
        status,
        lexical: assemble_lexical_block_refs(&merged, chosen_meta.as_deref(), base_version),
        conflicts,
    })
}

#[derive(Clone, Copy, Debug)]
struct DiffHunk {
    b_start: usize,
    b_end: usize,
    s_start: usize,
    s_end: usize,
}

fn diff_hunks(base: &[CanonicalBlock], side: &[CanonicalBlock]) -> Vec<DiffHunk> {
    let matches = lcs_matches(base, side);
    let mut hunks = Vec::new();
    let mut b_cur = 0usize;
    let mut s_cur = 0usize;

    for (bi, si) in matches {
        if bi > b_cur || si > s_cur {
            hunks.push(DiffHunk {
                b_start: b_cur,
                b_end: bi,
                s_start: s_cur,
                s_end: si,
            });
        }
        b_cur = bi + 1;
        s_cur = si + 1;
    }
    if b_cur < base.len() || s_cur < side.len() {
        hunks.push(DiffHunk {
            b_start: b_cur,
            b_end: base.len(),
            s_start: s_cur,
            s_end: side.len(),
        });
    }
    hunks
}

/// Two hunks overlap if their base ranges intersect, OR both are pure insertions at the exact same gap.
#[inline]
fn hunks_overlap(a: &DiffHunk, b: &DiffHunk) -> bool {
    if a.b_start == a.b_end && b.b_start == b.b_end {
        return a.b_start == b.b_start;
    }
    if a.b_start == a.b_end {
        return a.b_start > b.b_start && a.b_start < b.b_end;
    }
    if b.b_start == b.b_end {
        return b.b_start > a.b_start && b.b_start < a.b_end;
    }
    a.b_start < b.b_end && b.b_start < a.b_end
}

#[inline]
fn hunk_overlaps_span(h: &DiffHunk, span_start: usize, span_end: usize) -> bool {
    if span_start == span_end {
        return h.b_start == span_start && h.b_end == span_start;
    }
    if h.b_start == h.b_end {
        return h.b_start > span_start && h.b_start < span_end;
    }
    h.b_start < span_end && span_start < h.b_end
}

fn reconstruct_side_span_refs<'a>(
    base: &'a [CanonicalBlock],
    side: &'a [CanonicalBlock],
    hunks: &[DiffHunk],
    b_start: usize,
    b_end: usize,
) -> Vec<&'a CanonicalBlock> {
    let mut out = Vec::new();
    let mut cur = b_start;
    for h in hunks {
        if h.b_start > cur {
            out.extend(base[cur..h.b_start].iter());
        }
        out.extend(side[h.s_start..h.s_end].iter());
        cur = h.b_end;
    }
    if cur < b_end {
        out.extend(base[cur..b_end].iter());
    }
    out
}

#[derive(Clone, Debug)]
struct CanonicalBlock {
    hash: u64,
    json: String,
}

impl PartialEq for CanonicalBlock {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.json == other.json
    }
}
impl Eq for CanonicalBlock {}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn blocks_eq(a: &[CanonicalBlock], b: &[CanonicalBlock]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

fn block_refs_eq(a: &[&CanonicalBlock], b: &[&CanonicalBlock]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| *x == *y)
}

fn block_refs_to_json_repr(blocks: &[&CanonicalBlock]) -> String {
    if blocks.len() == 1 {
        return blocks[0].json.clone();
    }
    let mut out = String::from("[");
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&b.json);
    }
    out.push(']');
    out
}

fn extract_canonical_blocks(
    lexical_json: &str,
) -> Result<(Vec<CanonicalBlock>, Option<String>, u32), String> {
    let doc = parse_json(lexical_json).ok_or_else(|| String::from("invalid Lexical JSON"))?;
    let root = doc
        .root()
        .get("root")
        .filter(|v| v.is_object())
        .ok_or_else(|| String::from("not a Lexical document (root missing)"))?;
    if root.get("type").and_then(|v| v.as_str()) != Some("root") {
        return Err(String::from("not a Lexical document (root.type != \"root\")"));
    }
    let children = root
        .get("children")
        .and_then(|v| v.as_array())
        .ok_or_else(|| String::from("not a Lexical document (root.children missing)"))?;
    let version = root
        .get("version")
        .and_then(|v| v.as_u64())
        .unwrap_or(1) as u32;
    let root_meta = collect_extra_fields(root, &["children", "type"]);
    let mut out = Vec::with_capacity(children.len());
    for child in children {
        let mut json = String::with_capacity(160);
        child.write_json(&mut json);
        let hash = fnv1a_64(json.as_bytes());
        out.push(CanonicalBlock { hash, json });
    }
    Ok((out, root_meta, version))
}

fn assemble_lexical_block_refs(
    blocks: &[&CanonicalBlock],
    root_meta: Option<&str>,
    version: u32,
) -> String {
    let cap: usize = 96 + blocks.iter().map(|b| b.json.len() + 1).sum::<usize>();
    let mut out = String::with_capacity(cap);
    out.push_str("{\"root\":{\"children\":[");
    for (i, b) in blocks.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        out.push_str(&b.json);
    }
    out.push_str("],\"type\":\"root\"");
    if let Some(meta) = root_meta {
        let flags = append_extra_object_fields(meta, &["children", "type"], &mut out);
        if !flags.has_direction {
            out.push_str(",\"direction\":\"ltr\"");
        }
        if !flags.has_format {
            out.push_str(",\"format\":\"\"");
        }
        if !flags.has_indent {
            out.push_str(",\"indent\":0");
        }
        if !flags.has_version {
            out.push_str(",\"version\":");
            push_json_u64(&mut out, version as u64);
        }
    } else {
        out.push_str(",\"direction\":\"ltr\",\"format\":\"\",\"indent\":0,\"version\":");
        push_json_u64(&mut out, version as u64);
    }
    out.push_str("}}");
    out
}

/// Computes exact LCS matched index pairs `(a_idx, b_idx)` after trimming common prefix/suffix.
/// Uses O((N+M)·D) Myers shortest-edit-script diff for small-to-medium edit distances (D <= 512),
/// falling back to exact DP only for huge divergent documents.
fn lcs_matches(a: &[CanonicalBlock], b: &[CanonicalBlock]) -> Vec<(usize, usize)> {
    let mut prefix = 0usize;
    let min_len = a.len().min(b.len());
    while prefix < min_len && a[prefix] == b[prefix] {
        prefix += 1;
    }
    let mut suffix = 0usize;
    while suffix < (min_len - prefix)
        && a[a.len() - 1 - suffix] == b[b.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let mut matches = Vec::with_capacity(min_len);
    for i in 0..prefix {
        matches.push((i, i));
    }

    let a_mid = &a[prefix..a.len() - suffix];
    let b_mid = &b[prefix..b.len() - suffix];
    let n = a_mid.len();
    let m = b_mid.len();

    if n > 0 && m > 0 {
        let max_d = (n + m).min(512);
        if let Some(mid_matches) = myers_lcs_matches(a_mid, b_mid, prefix, max_d) {
            matches.extend(mid_matches);
        } else {
            let cols = m + 1;
            let mut dp = vec![0u32; (n + 1) * cols];
            for i in (0..n).rev() {
                for j in (0..m).rev() {
                    dp[i * cols + j] = if a_mid[i] == b_mid[j] {
                        dp[(i + 1) * cols + (j + 1)] + 1
                    } else {
                        dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                    };
                }
            }
            let mut i = 0usize;
            let mut j = 0usize;
            while i < n && j < m {
                if a_mid[i] == b_mid[j] {
                    matches.push((prefix + i, prefix + j));
                    i += 1;
                    j += 1;
                } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                    i += 1;
                } else {
                    j += 1;
                }
            }
        }
    }

    for k in 0..suffix {
        matches.push((a.len() - suffix + k, b.len() - suffix + k));
    }
    matches
}

fn myers_lcs_matches(
    a: &[CanonicalBlock],
    b: &[CanonicalBlock],
    prefix: usize,
    max_d: usize,
) -> Option<Vec<(usize, usize)>> {
    let n = a.len();
    let m = b.len();
    let off = max_d as isize;
    let mut v = vec![0isize; 2 * max_d + 1];
    // Flat compact trace buffer: step `d` (1..=found_d) stores `v[off-(d-1)..=off+(d-1)]`
    // (length `2*(d-1)+1`, starting at offset `(d-1)*(d-1)`).
    let mut trace: Vec<isize> = Vec::with_capacity(64);

    let mut found_d: Option<usize> = None;
    for d in 0..=max_d {
        if d > 0 {
            let prev_d = (d - 1) as isize;
            let lo = (off - prev_d) as usize;
            let hi = (off + prev_d) as usize;
            trace.extend_from_slice(&v[lo..=hi]);
        }
        let d_i = d as isize;
        let mut k = -d_i;
        while k <= d_i {
            let mut x = if k == -d_i
                || (k != d_i && v[(off + k - 1) as usize] < v[(off + k + 1) as usize])
            {
                v[(off + k + 1) as usize]
            } else {
                v[(off + k - 1) as usize] + 1
            };
            let mut y = x - k;
            while (x as usize) < n && (y as usize) < m && a[x as usize] == b[y as usize] {
                x += 1;
                y += 1;
            }
            v[(off + k) as usize] = x;
            if (x as usize) >= n && (y as usize) >= m {
                found_d = Some(d);
                break;
            }
            k += 2;
        }
        if found_d.is_some() {
            break;
        }
    }

    let d_final = found_d?;
    let mut rev_matches = Vec::with_capacity(n.min(m));
    let mut x = n as isize;
    let mut y = m as isize;

    for step in (1..=d_final).rev() {
        let prev_d = (step - 1) as isize;
        let base = (step - 1) * (step - 1);
        let prev_get = |diag: isize| -> isize { trace[base + (diag + prev_d) as usize] };

        let k = x - y;
        let step_i = step as isize;
        let prev_k = if k == -step_i || (k != step_i && prev_get(k - 1) < prev_get(k + 1)) {
            k + 1
        } else {
            k - 1
        };
        let prev_x = prev_get(prev_k);
        let prev_y = prev_x - prev_k;

        while x > prev_x && y > prev_y {
            x -= 1;
            y -= 1;
            rev_matches.push((prefix + x as usize, prefix + y as usize));
        }
        x = prev_x;
        y = prev_y;
    }
    while x > 0 && y > 0 {
        x -= 1;
        y -= 1;
        rev_matches.push((prefix + x as usize, prefix + y as usize));
    }
    rev_matches.reverse();
    Some(rev_matches)
}
