//! Canonical Typed Ghost 6.80 Document AST (`SpookyDocument`).
//!
//! Zero external dependencies: serializes and deserializes deterministically using `crate::json`
//! so both Cloudflare Workers WASM (`spooky-wasm`) and Apple Native (`spooky-ffi` / Swift 6)
//! share an identical typed wire representation.

use spooky_json::{parse_json, push_json_f64, push_json_str, push_json_u64, JsonRef};

// Ghost Lexical inline format bitmask constants.
pub const FORMAT_BOLD: u32 = 1;
pub const FORMAT_ITALIC: u32 = 2;
pub const FORMAT_STRIKETHROUGH: u32 = 4;
pub const FORMAT_UNDERLINE: u32 = 8;
pub const FORMAT_CODE: u32 = 16;
pub const FORMAT_SUBSCRIPT: u32 = 32;
pub const FORMAT_SUPERSCRIPT: u32 = 64;

#[derive(Clone, Debug, PartialEq)]
pub struct SpookyDocument {
    pub version: u32,
    pub blocks: Vec<SpookyBlock>,
    /// JSON object string preserving Ghost Lexical `root` attributes (`direction`, `format`, `indent`, `version`, etc.).
    pub root_meta: Option<String>,
}

impl SpookyDocument {
    pub fn empty() -> Self {
        Self {
            version: 1,
            blocks: Vec::new(),
            root_meta: None,
        }
    }

    /// Serializes this `SpookyDocument` into its deterministic canonical wire JSON format.
    pub fn to_json(&self) -> String {
        let mut out = String::with_capacity(256 + self.blocks.len() * 128);
        self.write_json(&mut out);
        out
    }

    pub fn write_json(&self, out: &mut String) {
        out.push_str("{\"version\":");
        push_json_u64(out, self.version as u64);
        out.push_str(",\"blocks\":[");
        for (i, block) in self.blocks.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            block.write_json(out);
        }
        out.push(']');
        if let Some(ref meta) = self.root_meta {
            out.push_str(",\"rootMeta\":");
            push_json_str(out, meta);
        }
        out.push('}');
    }

    /// Parses a `SpookyDocument` from its canonical wire JSON format.
    pub fn from_json(raw: &str) -> Result<Self, String> {
        let doc = parse_json(raw).ok_or_else(|| String::from("invalid SpookyDocument JSON"))?;
        let root = doc.root();
        if !root.is_object() {
            return Err(String::from("SpookyDocument must be a JSON object"));
        }
        let version = root
            .get("version")
            .and_then(|v| v.as_u64())
            .unwrap_or(1) as u32;
        let blocks_arr = root
            .get("blocks")
            .and_then(|v| v.as_array())
            .ok_or_else(|| String::from("SpookyDocument missing blocks array"))?;
        let mut blocks = Vec::with_capacity(blocks_arr.len());
        for b in blocks_arr {
            blocks.push(SpookyBlock::from_json_ref(b)?);
        }
        let root_meta = get_opt_str_alias(root, "rootMeta", "root_meta");
        Ok(Self {
            version,
            blocks,
            root_meta,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListType {
    Bullet,
    Number,
    Check,
}

impl ListType {
    pub fn as_str(self) -> &'static str {
        match self {
            ListType::Bullet => "bullet",
            ListType::Number => "number",
            ListType::Check => "check",
        }
    }

    pub fn from_str(s: &str) -> Self {
        match s {
            "number" => ListType::Number,
            "check" => ListType::Check,
            _ => ListType::Bullet,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    pub value: u32,
    pub checked: Option<bool>,
    pub children: Vec<InlineNode>,
    /// Nested sub-lists attached to this list item (Ghost Lexical represents nested lists as child `list` blocks).
    pub nested: Vec<SpookyBlock>,
    pub raw_meta: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GalleryImage {
    pub src: String,
    pub width: Option<u64>,
    pub height: Option<u64>,
    pub alt: Option<String>,
    pub title: Option<String>,
    pub caption: Option<String>,
    pub file_name: Option<String>,
    pub raw_extra: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum InlineNode {
    Text {
        text: String,
        format: u32,
        style: String,
        mode: String,
        detail: u32,
        node_type: Option<String>,
        raw_extra: Option<String>,
    },
    Link {
        url: String,
        rel: Option<String>,
        target: Option<String>,
        title: Option<String>,
        children: Vec<InlineNode>,
        raw_extra: Option<String>,
    },
    LineBreak,
    OpaqueInline {
        node_type: String,
        raw_json: String,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum SpookyBlock {
    Paragraph {
        children: Vec<InlineNode>,
        raw_meta: Option<String>,
    },
    Heading {
        level: u8,
        children: Vec<InlineNode>,
        raw_meta: Option<String>,
    },
    List {
        list_type: ListType,
        start: u32,
        items: Vec<ListItem>,
        raw_meta: Option<String>,
    },
    Quote {
        children: Vec<InlineNode>,
        raw_meta: Option<String>,
    },
    CodeBlock {
        code: String,
        language: Option<String>,
        caption: Option<String>,
        raw_extra: Option<String>,
    },
    HorizontalRule,
    Image {
        src: String,
        alt: Option<String>,
        title: Option<String>,
        caption: Option<String>,
        width: Option<u64>,
        height: Option<u64>,
        card_width: Option<String>,
        href: Option<String>,
        raw_extra: Option<String>,
    },
    Gallery {
        images: Vec<GalleryImage>,
        caption: Option<String>,
        raw_extra: Option<String>,
    },
    Callout {
        text: String,
        emoji: Option<String>,
        background_color: Option<String>,
        raw_extra: Option<String>,
    },
    Bookmark {
        url: String,
        metadata_json: Option<String>,
        caption: Option<String>,
        raw_extra: Option<String>,
    },
    Toggle {
        heading: String,
        content: String,
        raw_extra: Option<String>,
    },
    Html {
        html: String,
        visibility_json: Option<String>,
        raw_extra: Option<String>,
    },
    Embed {
        url: String,
        html: Option<String>,
        metadata_json: Option<String>,
        caption: Option<String>,
        raw_extra: Option<String>,
    },
    Video {
        src: String,
        caption: Option<String>,
        width: Option<u64>,
        height: Option<u64>,
        thumbnail_src: Option<String>,
        raw_extra: Option<String>,
    },
    Audio {
        src: String,
        title: Option<String>,
        duration: Option<f64>,
        thumbnail_src: Option<String>,
        raw_extra: Option<String>,
    },
    Button {
        text: String,
        url: String,
        alignment: Option<String>,
        raw_extra: Option<String>,
    },
    Paywall,
    /// Lossless passthrough for `header`, `signup`, `call-to-action`, `product`, `file`,
    /// `email`, `email-cta`, `transistor`, `markdown`, `aside`, or any unknown future Ghost node.
    OpaqueCard {
        node_type: String,
        raw_json: String,
    },
}

impl SpookyBlock {
    pub fn kind_name(&self) -> &str {
        match self {
            SpookyBlock::Paragraph { .. } => "paragraph",
            SpookyBlock::Heading { .. } => "heading",
            SpookyBlock::List { .. } => "list",
            SpookyBlock::Quote { .. } => "quote",
            SpookyBlock::CodeBlock { .. } => "codeblock",
            SpookyBlock::HorizontalRule => "horizontalrule",
            SpookyBlock::Image { .. } => "image",
            SpookyBlock::Gallery { .. } => "gallery",
            SpookyBlock::Callout { .. } => "callout",
            SpookyBlock::Bookmark { .. } => "bookmark",
            SpookyBlock::Toggle { .. } => "toggle",
            SpookyBlock::Html { .. } => "html",
            SpookyBlock::Embed { .. } => "embed",
            SpookyBlock::Video { .. } => "video",
            SpookyBlock::Audio { .. } => "audio",
            SpookyBlock::Button { .. } => "button",
            SpookyBlock::Paywall => "paywall",
            SpookyBlock::OpaqueCard { node_type, .. } => node_type.as_str(),
        }
    }

    pub fn write_json(&self, out: &mut String) {
        match self {
            SpookyBlock::Paragraph { children, raw_meta } => {
                out.push_str("{\"type\":\"paragraph\",\"children\":");
                write_inline_array(children, out);
                push_opt_str_field(out, "rawMeta", raw_meta.as_deref());
                out.push('}');
            }
            SpookyBlock::Heading {
                level,
                children,
                raw_meta,
            } => {
                out.push_str("{\"type\":\"heading\",\"level\":");
                push_json_u64(out, *level as u64);
                out.push_str(",\"children\":");
                write_inline_array(children, out);
                push_opt_str_field(out, "rawMeta", raw_meta.as_deref());
                out.push('}');
            }
            SpookyBlock::List {
                list_type,
                start,
                items,
                raw_meta,
            } => {
                out.push_str("{\"type\":\"list\",\"listType\":");
                push_json_str(out, list_type.as_str());
                out.push_str(",\"start\":");
                push_json_u64(out, *start as u64);
                out.push_str(",\"items\":[");
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    item.write_json(out);
                }
                out.push(']');
                push_opt_str_field(out, "rawMeta", raw_meta.as_deref());
                out.push('}');
            }
            SpookyBlock::Quote { children, raw_meta } => {
                out.push_str("{\"type\":\"quote\",\"children\":");
                write_inline_array(children, out);
                push_opt_str_field(out, "rawMeta", raw_meta.as_deref());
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
                push_opt_str_field(out, "language", language.as_deref());
                push_opt_str_field(out, "caption", caption.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
                out.push('}');
            }
            SpookyBlock::HorizontalRule => {
                out.push_str("{\"type\":\"horizontalrule\"}");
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
                push_opt_str_field(out, "alt", alt.as_deref());
                push_opt_str_field(out, "title", title.as_deref());
                push_opt_str_field(out, "caption", caption.as_deref());
                push_opt_u64_field(out, "width", *width);
                push_opt_u64_field(out, "height", *height);
                push_opt_str_field(out, "cardWidth", card_width.as_deref());
                push_opt_str_field(out, "href", href.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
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
                    img.write_json(out);
                }
                out.push(']');
                push_opt_str_field(out, "caption", caption.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
                out.push('}');
            }
            SpookyBlock::Callout {
                text,
                emoji,
                background_color,
                raw_extra,
            } => {
                out.push_str("{\"type\":\"callout\",\"text\":");
                push_json_str(out, text);
                push_opt_str_field(out, "emoji", emoji.as_deref());
                push_opt_str_field(out, "backgroundColor", background_color.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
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
                push_opt_str_field(out, "metadataJson", metadata_json.as_deref());
                push_opt_str_field(out, "caption", caption.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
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
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
                out.push('}');
            }
            SpookyBlock::Html {
                html,
                visibility_json,
                raw_extra,
            } => {
                out.push_str("{\"type\":\"html\",\"html\":");
                push_json_str(out, html);
                push_opt_str_field(out, "visibilityJson", visibility_json.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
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
                push_opt_str_field(out, "html", html.as_deref());
                push_opt_str_field(out, "metadataJson", metadata_json.as_deref());
                push_opt_str_field(out, "caption", caption.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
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
                push_opt_str_field(out, "caption", caption.as_deref());
                push_opt_u64_field(out, "width", *width);
                push_opt_u64_field(out, "height", *height);
                push_opt_str_field(out, "thumbnailSrc", thumbnail_src.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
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
                push_opt_str_field(out, "title", title.as_deref());
                if let Some(d) = duration {
                    out.push_str(",\"duration\":");
                    push_json_f64(out, *d);
                }
                push_opt_str_field(out, "thumbnailSrc", thumbnail_src.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
                out.push('}');
            }
            SpookyBlock::Button {
                text,
                url,
                alignment,
                raw_extra,
            } => {
                out.push_str("{\"type\":\"button\",\"text\":");
                push_json_str(out, text);
                out.push_str(",\"url\":");
                push_json_str(out, url);
                push_opt_str_field(out, "alignment", alignment.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
                out.push('}');
            }
            SpookyBlock::Paywall => {
                out.push_str("{\"type\":\"paywall\"}");
            }
            SpookyBlock::OpaqueCard {
                node_type,
                raw_json,
            } => {
                out.push_str("{\"type\":\"opaque\",\"nodeType\":");
                push_json_str(out, node_type);
                out.push_str(",\"rawJson\":");
                push_json_str(out, raw_json);
                out.push('}');
            }
        }
    }

    pub fn from_json_ref(val: JsonRef<'_, '_>) -> Result<Self, String> {
        let obj = val
            .as_object()
            .ok_or_else(|| String::from("block must be an object"))?;
        let mut btype: Option<&str> = None;
        let mut children: Option<JsonRef<'_, '_>> = None;
        let mut raw_meta: Option<&str> = None;
        let mut raw_extra: Option<&str> = None;
        let mut level: u64 = 2;
        let mut list_type_str: Option<&str> = None;
        let mut start: u32 = 1;
        let mut items_ref: Option<JsonRef<'_, '_>> = None;
        for (k, v) in obj.iter() {
            match k {
                "type" => btype = v.as_str(),
                "children" => children = Some(v),
                "rawMeta" | "raw_meta" => {
                    if k == "rawMeta" || raw_meta.is_none() {
                        raw_meta = v.as_str();
                    }
                }
                "rawExtra" | "raw_extra" => {
                    if k == "rawExtra" || raw_extra.is_none() {
                        raw_extra = v.as_str();
                    }
                }
                "level" => level = v.as_u64().unwrap_or(2),
                "listType" | "list_type" => {
                    if k == "listType" || list_type_str.is_none() {
                        list_type_str = v.as_str();
                    }
                }
                "start" => start = v.as_u64().unwrap_or(1) as u32,
                "items" => items_ref = Some(v),
                _ => {}
            }
        }
        let btype = btype.ok_or_else(|| String::from("block missing type"))?;
        match btype {
            "paragraph" => Ok(SpookyBlock::Paragraph {
                children: parse_inline_array(children)?,
                raw_meta: raw_meta.map(|s| s.to_string()),
            }),
            "heading" => Ok(SpookyBlock::Heading {
                level: level.clamp(1, 6) as u8,
                children: parse_inline_array(children)?,
                raw_meta: raw_meta.map(|s| s.to_string()),
            }),
            "list" => {
                let mut items = Vec::new();
                if let Some(arr) = items_ref.and_then(|v| v.as_array()) {
                    items.reserve(arr.len());
                    for it in arr {
                        items.push(ListItem::from_json_ref(it)?);
                    }
                }
                Ok(SpookyBlock::List {
                    list_type: ListType::from_str(list_type_str.unwrap_or("bullet")),
                    start,
                    items,
                    raw_meta: raw_meta.map(|s| s.to_string()),
                })
            }
            "quote" => Ok(SpookyBlock::Quote {
                children: parse_inline_array(children)?,
                raw_meta: raw_meta.map(|s| s.to_string()),
            }),
            "codeblock" => Ok(SpookyBlock::CodeBlock {
                code: get_str(val, "code"),
                language: get_opt_str(val, "language"),
                caption: get_opt_str(val, "caption"),
                raw_extra: raw_extra.map(|s| s.to_string()),
            }),
            "horizontalrule" => Ok(SpookyBlock::HorizontalRule),
            "image" => Ok(SpookyBlock::Image {
                src: get_str(val, "src"),
                alt: get_opt_str(val, "alt"),
                title: get_opt_str(val, "title"),
                caption: get_opt_str(val, "caption"),
                width: val.get("width").and_then(|v| v.as_u64()),
                height: val.get("height").and_then(|v| v.as_u64()),
                card_width: get_opt_str_alias(val, "cardWidth", "card_width"),
                href: get_opt_str(val, "href"),
                raw_extra: raw_extra.map(|s| s.to_string()),
            }),
            "gallery" => {
                let mut images = Vec::new();
                if let Some(arr) = val.get("images").and_then(|v| v.as_array()) {
                    for img in arr {
                        images.push(GalleryImage::from_json_ref(img));
                    }
                }
                Ok(SpookyBlock::Gallery {
                    images,
                    caption: get_opt_str(val, "caption"),
                    raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
                })
            }
            "callout" => Ok(SpookyBlock::Callout {
                text: get_str(val, "text"),
                emoji: get_opt_str(val, "emoji"),
                background_color: get_opt_str_alias(val, "backgroundColor", "background_color"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "bookmark" => Ok(SpookyBlock::Bookmark {
                url: get_str(val, "url"),
                metadata_json: get_opt_str_alias(val, "metadataJson", "metadata_json"),
                caption: get_opt_str(val, "caption"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "toggle" => Ok(SpookyBlock::Toggle {
                heading: get_str(val, "heading"),
                content: get_str(val, "content"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "html" => Ok(SpookyBlock::Html {
                html: get_str(val, "html"),
                visibility_json: get_opt_str_alias(val, "visibilityJson", "visibility_json"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "embed" => Ok(SpookyBlock::Embed {
                url: get_str(val, "url"),
                html: get_opt_str(val, "html"),
                metadata_json: get_opt_str_alias(val, "metadataJson", "metadata_json"),
                caption: get_opt_str(val, "caption"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "video" => Ok(SpookyBlock::Video {
                src: get_str(val, "src"),
                caption: get_opt_str(val, "caption"),
                width: val.get("width").and_then(|v| v.as_u64()),
                height: val.get("height").and_then(|v| v.as_u64()),
                thumbnail_src: get_opt_str_alias(val, "thumbnailSrc", "thumbnail_src"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "audio" => Ok(SpookyBlock::Audio {
                src: get_str(val, "src"),
                title: get_opt_str(val, "title"),
                duration: val.get("duration").and_then(|v| v.as_f64()),
                thumbnail_src: get_opt_str_alias(val, "thumbnailSrc", "thumbnail_src"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "button" => Ok(SpookyBlock::Button {
                text: get_str(val, "text"),
                url: get_str(val, "url"),
                alignment: get_opt_str(val, "alignment"),
                raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
            }),
            "paywall" => Ok(SpookyBlock::Paywall),
            "opaque" => {
                let node_type = get_opt_str_alias(val, "nodeType", "node_type")
                    .ok_or_else(|| String::from("opaque block missing nodeType"))?;
                let raw_json = get_opt_str_alias(val, "rawJson", "raw_json")
                    .ok_or_else(|| String::from("opaque block missing rawJson"))?;
                Ok(SpookyBlock::OpaqueCard {
                    node_type,
                    raw_json,
                })
            }
            other => Err(format!("unknown SpookyBlock type: {other}")),
        }
    }
}

impl ListItem {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"value\":");
        push_json_u64(out, self.value as u64);
        if let Some(checked) = self.checked {
            out.push_str(",\"checked\":");
            out.push_str(if checked { "true" } else { "false" });
        }
        out.push_str(",\"children\":");
        write_inline_array(&self.children, out);
        if !self.nested.is_empty() {
            out.push_str(",\"nested\":[");
            for (i, b) in self.nested.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                b.write_json(out);
            }
            out.push(']');
        }
        push_opt_str_field(out, "rawMeta", self.raw_meta.as_deref());
        out.push('}');
    }

    fn from_json_ref(val: JsonRef<'_, '_>) -> Result<Self, String> {
        let value = val.get("value").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
        let checked = val.get("checked").and_then(|v| v.as_bool());
        let children = parse_inline_array(val.get("children"))?;
        let mut nested = Vec::new();
        if let Some(arr) = val.get("nested").and_then(|v| v.as_array()) {
            for b in arr {
                nested.push(SpookyBlock::from_json_ref(b)?);
            }
        }
        let raw_meta = get_opt_str_alias(val, "rawMeta", "raw_meta");
        Ok(Self {
            value,
            checked,
            children,
            nested,
            raw_meta,
        })
    }
}

impl GalleryImage {
    fn write_json(&self, out: &mut String) {
        out.push_str("{\"src\":");
        push_json_str(out, &self.src);
        push_opt_u64_field(out, "width", self.width);
        push_opt_u64_field(out, "height", self.height);
        push_opt_str_field(out, "alt", self.alt.as_deref());
        push_opt_str_field(out, "title", self.title.as_deref());
        push_opt_str_field(out, "caption", self.caption.as_deref());
        push_opt_str_field(out, "fileName", self.file_name.as_deref());
        push_opt_str_field(out, "rawExtra", self.raw_extra.as_deref());
        out.push('}');
    }

    fn from_json_ref(val: JsonRef<'_, '_>) -> Self {
        Self {
            src: get_str(val, "src"),
            width: val.get("width").and_then(|v| v.as_u64()),
            height: val.get("height").and_then(|v| v.as_u64()),
            alt: get_opt_str(val, "alt"),
            title: get_opt_str(val, "title"),
            caption: get_opt_str(val, "caption"),
            file_name: get_opt_str_alias(val, "fileName", "file_name"),
            raw_extra: get_opt_str_alias(val, "rawExtra", "raw_extra"),
        }
    }
}

impl InlineNode {
    pub fn plain_text(text: impl Into<String>) -> Self {
        InlineNode::Text {
            text: text.into(),
            format: 0,
            style: String::new(),
            mode: String::from("normal"),
            detail: 0,
            node_type: None,
            raw_extra: None,
        }
    }

    pub fn formatted_text(text: impl Into<String>, format: u32) -> Self {
        InlineNode::Text {
            text: text.into(),
            format,
            style: String::new(),
            mode: String::from("normal"),
            detail: 0,
            node_type: None,
            raw_extra: None,
        }
    }

    pub fn write_json(&self, out: &mut String) {
        match self {
            InlineNode::Text {
                text,
                format,
                style,
                mode,
                detail,
                node_type,
                raw_extra,
            } => {
                out.push_str("{\"type\":\"text\",\"text\":");
                push_json_str(out, text);
                out.push_str(",\"format\":");
                push_json_u64(out, *format as u64);
                out.push_str(",\"style\":");
                push_json_str(out, style);
                out.push_str(",\"mode\":");
                push_json_str(out, mode);
                out.push_str(",\"detail\":");
                push_json_u64(out, *detail as u64);
                push_opt_str_field(out, "nodeType", node_type.as_deref());
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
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
                push_opt_str_field(out, "rel", rel.as_deref());
                push_opt_str_field(out, "target", target.as_deref());
                push_opt_str_field(out, "title", title.as_deref());
                out.push_str(",\"children\":");
                write_inline_array(children, out);
                push_opt_str_field(out, "rawExtra", raw_extra.as_deref());
                out.push('}');
            }
            InlineNode::LineBreak => {
                out.push_str("{\"type\":\"linebreak\"}");
            }
            InlineNode::OpaqueInline {
                node_type,
                raw_json,
            } => {
                out.push_str("{\"type\":\"opaque\",\"nodeType\":");
                push_json_str(out, node_type);
                out.push_str(",\"rawJson\":");
                push_json_str(out, raw_json);
                out.push('}');
            }
        }
    }

    pub fn from_json_ref(val: JsonRef<'_, '_>) -> Result<Self, String> {
        let obj = val
            .as_object()
            .ok_or_else(|| String::from("inline node must be an object"))?;
        let mut itype: Option<&str> = None;
        let mut text: Option<&str> = None;
        let mut format: u32 = 0;
        let mut style: Option<&str> = None;
        let mut mode: Option<&str> = None;
        let mut detail: u32 = 0;
        let mut node_type: Option<&str> = None;
        let mut raw_extra: Option<&str> = None;
        let mut url: Option<&str> = None;
        let mut rel: Option<&str> = None;
        let mut target: Option<&str> = None;
        let mut title: Option<&str> = None;
        let mut children: Option<JsonRef<'_, '_>> = None;
        let mut raw_json: Option<&str> = None;

        for (k, v) in obj.iter() {
            match k {
                "type" => itype = v.as_str(),
                "text" => text = v.as_str(),
                "format" => format = v.as_u64().unwrap_or(0) as u32,
                "style" => style = v.as_str(),
                "mode" => mode = v.as_str(),
                "detail" => detail = v.as_u64().unwrap_or(0) as u32,
                "nodeType" | "node_type" => {
                    if k == "nodeType" || node_type.is_none() {
                        node_type = v.as_str();
                    }
                }
                "rawExtra" | "raw_extra" => {
                    if k == "rawExtra" || raw_extra.is_none() {
                        raw_extra = v.as_str();
                    }
                }
                "url" => url = v.as_str(),
                "rel" => rel = v.as_str(),
                "target" => target = v.as_str(),
                "title" => title = v.as_str(),
                "children" => children = Some(v),
                "rawJson" | "raw_json" => {
                    if k == "rawJson" || raw_json.is_none() {
                        raw_json = v.as_str();
                    }
                }
                _ => {}
            }
        }

        match itype.ok_or_else(|| String::from("inline node missing type"))? {
            "text" => Ok(InlineNode::Text {
                text: text.unwrap_or("").to_string(),
                format,
                style: style.unwrap_or("").to_string(),
                mode: mode.unwrap_or("normal").to_string(),
                detail,
                node_type: node_type.map(|s| s.to_string()),
                raw_extra: raw_extra.map(|s| s.to_string()),
            }),
            "link" => Ok(InlineNode::Link {
                url: url.unwrap_or("").to_string(),
                rel: rel.map(|s| s.to_string()),
                target: target.map(|s| s.to_string()),
                title: title.map(|s| s.to_string()),
                children: parse_inline_array(children)?,
                raw_extra: raw_extra.map(|s| s.to_string()),
            }),
            "linebreak" => Ok(InlineNode::LineBreak),
            "opaque" => Ok(InlineNode::OpaqueInline {
                node_type: node_type.unwrap_or("unknown").to_string(),
                raw_json: raw_json
                    .map(|s| s.to_string())
                    .ok_or_else(|| String::from("opaque inline missing rawJson"))?,
            }),
            other => Err(format!("unknown InlineNode type: {other}")),
        }
    }
}

fn write_inline_array(nodes: &[InlineNode], out: &mut String) {
    out.push('[');
    for (i, n) in nodes.iter().enumerate() {
        if i > 0 {
            out.push(',');
        }
        n.write_json(out);
    }
    out.push(']');
}

fn parse_inline_array(val: Option<JsonRef<'_, '_>>) -> Result<Vec<InlineNode>, String> {
    let mut out = Vec::new();
    if let Some(arr) = val.and_then(|v| v.as_array()) {
        out.reserve(arr.len());
        for item in arr {
            out.push(InlineNode::from_json_ref(item)?);
        }
    }
    Ok(out)
}

#[inline]
fn get_str(val: JsonRef<'_, '_>, key: &str) -> String {
    val.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

#[inline]
fn get_opt_str(val: JsonRef<'_, '_>, key: &str) -> Option<String> {
    val.get(key).and_then(|v| v.as_str()).map(|s| s.to_string())
}

#[inline]
fn get_opt_str_alias(val: JsonRef<'_, '_>, primary: &str, alias: &str) -> Option<String> {
    val.get(primary)
        .or_else(|| val.get(alias))
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
}

#[inline]
fn push_opt_str_field(out: &mut String, key: &str, val: Option<&str>) {
    if let Some(s) = val {
        out.push(',');
        push_json_str(out, key);
        out.push(':');
        push_json_str(out, s);
    }
}

#[inline]
fn push_opt_u64_field(out: &mut String, key: &str, val: Option<u64>) {
    if let Some(n) = val {
        out.push(',');
        push_json_str(out, key);
        out.push(':');
        push_json_u64(out, n);
    }
}
