//! SIMD128-accelerated RFC-4180 CSV parser for ghost-cf.
//!
//! Uses 64-byte SIMD128 bitmask classification (`simd::scan_csv_chunk64`) so each byte
//! is loaded into SIMD registers once and structural delimiters (`"`, `,`, `\r`, `\n`)
//! are dispatched purely with `trailing_zeros` bitmask iteration.
//!
//! Supports two output modes sharing a single zero-duplication parsing kernel:
//! - `HybridSink` (`csv_parse_owned_input`): input is UTF-8 encoded from a JS `string`.
//!   Verbatim fields emit `(utf16_start, utf16_len)` coordinates into the caller's JS `string`;
//!   only fields needing `""` unescaping or post-quote concatenation are copied into `data`.
//! - `ContiguousSink` (`csv_parse_bytes`): input is raw `&[u8]`.
//!   All decoded field bytes are packed contiguously into `data` (UTF-8 validated/lossy-normalized)
//!   with per-field UTF-16 code-unit lengths in `meta`, enabling one `TextDecoder.decode()` + O(1) slices.

use spooky_simd as simd;

pub const STATUS_OK: u8 = 0;
pub const STATUS_ERR_UNESCAPED_QUOTE: u8 = 1;
pub const STATUS_ERR_UNCLOSED_QUOTE: u8 = 2;

const ESCAPED_FLAG: u32 = 0x8000_0000;
const LEN_MASK: u32 = 0x7fff_ffff;

/// Reusable input buffer so callers (such as JS/WASM) can write UTF-8 directly via
/// `TextEncoder.encodeInto` without byte-by-byte string conversion overhead.
pub struct CsvInputBuffer {
    buf: Vec<u8>,
}

impl CsvInputBuffer {
    pub fn new(cap: usize) -> Self {
        Self {
            buf: Vec::with_capacity(cap),
        }
    }

    pub fn ptr(&mut self) -> *mut u8 {
        self.buf.as_mut_ptr()
    }

    pub fn cap(&self) -> usize {
        self.buf.capacity()
    }

    /// Preserves the first `written` bytes written externally and ensures total capacity `new_cap`.
    pub fn reserve_total(&mut self, written: usize, new_cap: usize) -> *mut u8 {
        assert!(written <= self.buf.capacity(), "written exceeds buffer capacity");
        // SAFETY: Caller initialized `0..written` bytes (`u8` has no drop glue).
        unsafe { self.buf.set_len(written) };
        if new_cap > self.buf.capacity() {
            self.buf.reserve(new_cap - written);
        }
        self.buf.as_mut_ptr()
    }
}

/// Output buffers and parse status returned from CSV parsing.
pub struct CsvParseResult {
    status: u8,
    rows: u32,
    data: Vec<u8>,
    meta: Vec<u32>,
}

impl CsvParseResult {
    pub fn status(&self) -> u8 {
        self.status
    }

    pub fn rows(&self) -> u32 {
        self.rows
    }

    pub fn data_ptr(&self) -> *const u8 {
        self.data.as_ptr()
    }

    pub fn data_len(&self) -> usize {
        self.data.len()
    }

    pub fn meta_ptr(&self) -> *const u32 {
        self.meta.as_ptr()
    }

    pub fn meta_len(&self) -> usize {
        self.meta.len()
    }
}

impl CsvParseResult {
    #[inline]
    fn error(status: u8) -> Self {
        Self {
            status,
            rows: 0,
            data: Vec::new(),
            meta: Vec::new(),
        }
    }
}

#[derive(Clone, Copy)]
struct RowToken {
    meta_len: usize,
    data_len: usize,
}

#[derive(Clone, Copy)]
struct EscapedToken {
    data_len: usize,
}

trait CsvSink {
    const TRACK_INPUT_UTF16: bool;

    fn begin_row(&mut self) -> RowToken;
    fn finish_row(&mut self, token: RowToken, ncols: usize);
    fn discard_row(&mut self, token: RowToken);

    fn push_empty_field(&mut self);
    fn push_verbatim(&mut self, slice: &[u8], utf16_start: usize, ulen: usize, has_na: bool);

    fn begin_escaped(&mut self) -> EscapedToken;
    fn append_escaped(&mut self, bytes: &[u8]);
    fn append_escaped_byte(&mut self, b: u8);
    fn escaped_len(&self, token: EscapedToken) -> usize;
    fn discard_escaped(&mut self, token: EscapedToken);
    fn finish_escaped(&mut self, token: EscapedToken, may_have_na: bool);
}

struct HybridSink {
    input_len: usize,
    data: Vec<u8>,
    meta: Vec<u32>,
    rows: u32,
}

impl HybridSink {
    fn new(input_len: usize) -> Self {
        Self {
            input_len,
            data: Vec::new(),
            meta: Vec::with_capacity((input_len / 8).clamp(64, 1 << 20)),
            rows: 0,
        }
    }
}

impl CsvSink for HybridSink {
    const TRACK_INPUT_UTF16: bool = true;

    #[inline]
    fn begin_row(&mut self) -> RowToken {
        let token = RowToken {
            meta_len: self.meta.len(),
            data_len: self.data.len(),
        };
        self.meta.push(0);
        token
    }

    #[inline]
    fn finish_row(&mut self, token: RowToken, ncols: usize) {
        self.meta[token.meta_len] = ncols as u32;
        self.rows += 1;
    }

    #[inline]
    fn discard_row(&mut self, token: RowToken) {
        self.meta.truncate(token.meta_len);
        self.data.truncate(token.data_len);
    }

    #[inline]
    fn push_empty_field(&mut self) {
        self.meta.push(0);
        self.meta.push(0);
    }

    #[inline]
    fn push_verbatim(&mut self, _slice: &[u8], utf16_start: usize, ulen: usize, _has_na: bool) {
        if ulen == 0 {
            self.meta.push(0);
            self.meta.push(0);
        } else {
            self.meta.push(utf16_start as u32);
            self.meta.push((ulen as u32) & LEN_MASK);
        }
    }

    #[inline]
    fn begin_escaped(&mut self) -> EscapedToken {
        if self.data.capacity() == 0 {
            self.data.reserve((self.input_len / 2).clamp(256, 8 << 20));
        }
        EscapedToken {
            data_len: self.data.len(),
        }
    }

    #[inline]
    fn append_escaped(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    #[inline]
    fn append_escaped_byte(&mut self, b: u8) {
        self.data.push(b);
    }

    #[inline]
    fn escaped_len(&self, token: EscapedToken) -> usize {
        self.data.len() - token.data_len
    }

    #[inline]
    fn discard_escaped(&mut self, token: EscapedToken) {
        self.data.truncate(token.data_len);
    }

    #[inline]
    fn finish_escaped(&mut self, token: EscapedToken, may_have_na: bool) {
        let slice = &self.data[token.data_len..];
        let ulen = if !may_have_na {
            slice.len()
        } else {
            simd::count_utf16_units(slice)
        };
        self.meta.push(0);
        self.meta.push(((ulen as u32) & LEN_MASK) | ESCAPED_FLAG);
    }
}

struct ContiguousSink {
    data: Vec<u8>,
    meta: Vec<u32>,
    rows: u32,
}

impl ContiguousSink {
    fn new(input_len: usize) -> Self {
        Self {
            data: Vec::with_capacity(input_len),
            meta: Vec::with_capacity((input_len / 12).clamp(64, 1 << 20)),
            rows: 0,
        }
    }

    #[inline]
    fn push_valid_utf8_len(&mut self, start: usize) {
        if core::str::from_utf8(&self.data[start..]).is_err() {
            let owned = String::from_utf8_lossy(&self.data[start..]).into_owned();
            self.data.truncate(start);
            self.data.extend_from_slice(owned.as_bytes());
        }
        let ulen = simd::count_utf16_units(&self.data[start..]);
        self.meta.push(ulen as u32);
    }
}

impl CsvSink for ContiguousSink {
    const TRACK_INPUT_UTF16: bool = false;

    #[inline]
    fn begin_row(&mut self) -> RowToken {
        let token = RowToken {
            meta_len: self.meta.len(),
            data_len: self.data.len(),
        };
        self.meta.push(0);
        token
    }

    #[inline]
    fn finish_row(&mut self, token: RowToken, ncols: usize) {
        self.meta[token.meta_len] = ncols as u32;
        self.rows += 1;
    }

    #[inline]
    fn discard_row(&mut self, token: RowToken) {
        self.meta.truncate(token.meta_len);
        self.data.truncate(token.data_len);
    }

    #[inline]
    fn push_empty_field(&mut self) {
        self.meta.push(0);
    }

    #[inline]
    fn push_verbatim(&mut self, slice: &[u8], _utf16_start: usize, _ulen: usize, has_na: bool) {
        let start = self.data.len();
        self.data.extend_from_slice(slice);
        if !has_na {
            self.meta.push(slice.len() as u32);
        } else {
            self.push_valid_utf8_len(start);
        }
    }

    #[inline]
    fn begin_escaped(&mut self) -> EscapedToken {
        EscapedToken {
            data_len: self.data.len(),
        }
    }

    #[inline]
    fn append_escaped(&mut self, bytes: &[u8]) {
        self.data.extend_from_slice(bytes);
    }

    #[inline]
    fn append_escaped_byte(&mut self, b: u8) {
        self.data.push(b);
    }

    #[inline]
    fn escaped_len(&self, token: EscapedToken) -> usize {
        self.data.len() - token.data_len
    }

    #[inline]
    fn discard_escaped(&mut self, token: EscapedToken) {
        self.data.truncate(token.data_len);
    }

    #[inline]
    fn finish_escaped(&mut self, token: EscapedToken, may_have_na: bool) {
        if !may_have_na {
            let ulen = self.data.len() - token.data_len;
            self.meta.push(ulen as u32);
        } else {
            self.push_valid_utf8_len(token.data_len);
        }
    }
}

#[derive(Clone, Copy)]
enum FieldMode {
    Start,
    UnquotedVerbatim {
        start: usize,
        has_na: bool,
    },
    QuotedVerbatim {
        content_start: usize,
        has_na: bool,
    },
    QuotedEscaped {
        esc: EscapedToken,
        raw_start: usize,
        seg_start: usize,
        has_na: bool,
    },
    UnquotedTailEscaped {
        esc: EscapedToken,
        raw_start: usize,
        seg_start: usize,
        has_na: bool,
    },
}

#[inline]
fn eol_len(src: &[u8], pos: usize) -> usize {
    if src[pos] == b'\r' && pos + 1 < src.len() && src[pos + 1] == b'\n' {
        2
    } else {
        1
    }
}

#[inline]
fn range_has_na(non_ascii: u64, s: usize, e: usize) -> bool {
    if e <= s {
        false
    } else {
        let mask = ((!0u64) >> (64 - (e - s))) << s;
        (non_ascii & mask) != 0
    }
}

#[inline]
fn emit_verbatim<S: CsvSink>(
    sink: &mut S,
    src: &[u8],
    start: usize,
    end: usize,
    has_na: bool,
    utf16_shrink: &mut usize,
) {
    let slice = &src[start..end];
    if S::TRACK_INPUT_UTF16 {
        let utf16_start = start - *utf16_shrink;
        let ulen = if !has_na {
            slice.len()
        } else {
            let u = simd::count_utf16_units(slice);
            *utf16_shrink += slice.len() - u;
            u
        };
        sink.push_verbatim(slice, utf16_start, ulen, has_na);
    } else {
        sink.push_verbatim(slice, 0, 0, has_na);
    }
}

#[inline]
fn track_escaped_raw_utf16<S: CsvSink>(
    src: &[u8],
    raw_start: usize,
    end: usize,
    has_na: bool,
    utf16_shrink: &mut usize,
) {
    if S::TRACK_INPUT_UTF16 && has_na {
        let raw_slice = &src[raw_start..end];
        let u = simd::count_utf16_units(raw_slice);
        *utf16_shrink += raw_slice.len() - u;
    }
}

fn parse_csv_core<S: CsvSink>(src: &[u8], sink: &mut S) -> u8 {
    let n = src.len();
    let mut block = 0usize;
    let mut utf16_shrink = 0usize;

    // Strip a single leading UTF-8 BOM (`\uFEFF`) if present.
    if n >= 3 && src[0] == 0xef && src[1] == 0xbb && src[2] == 0xbf {
        block = 3;
        if S::TRACK_INPUT_UTF16 {
            utf16_shrink = 2;
        }
    }

    let mut row_token = sink.begin_row();
    let mut ncols = 0usize;
    let mut mode = FieldMode::Start;
    let mut skip_prefix = 0usize;

    while block + 64 <= n {
        let chunk: &[u8; 64] = src[block..block + 64].try_into().unwrap();
        let masks = simd::scan_csv_chunk64(chunk);
        let mut cursor = skip_prefix;
        skip_prefix = 0;

        // Fast quote-free pure-ASCII chunk loop: iterates delimiter bits directly without
        // enum dispatch or per-field non-ASCII range masking.
        if masks.quotes == 0 && masks.non_ascii == 0 {
            let fast_start = match mode {
                FieldMode::Start => Some(block + cursor),
                FieldMode::UnquotedVerbatim {
                    start,
                    has_na: false,
                } => Some(start),
                _ => None,
            };
            if let Some(mut fstart) = fast_start {
                let mut d_rem = masks.delims & (!0u64 << cursor);
                while d_rem != 0 {
                    let pos = d_rem.trailing_zeros() as usize;
                    let abs_pos = block + pos;
                    let is_comma = src[abs_pos] == b',';
                    if abs_pos != fstart {
                        let slice = &src[fstart..abs_pos];
                        let ustart = if S::TRACK_INPUT_UTF16 { fstart - utf16_shrink } else { 0 };
                        sink.push_verbatim(slice, ustart, slice.len(), false);
                        ncols += 1;
                    } else if is_comma || ncols > 0 {
                        sink.push_empty_field();
                        ncols += 1;
                    }
                    if is_comma {
                        fstart = abs_pos + 1;
                        d_rem &= d_rem - 1;
                    } else {
                        let adv = eol_len(src, abs_pos);
                        if ncols > 0 {
                            sink.finish_row(row_token, ncols);
                        } else {
                            sink.discard_row(row_token);
                        }
                        row_token = sink.begin_row();
                        ncols = 0;
                        let next_pos = pos + adv;
                        fstart = block + next_pos;
                        if next_pos < 64 {
                            d_rem &= !0u64 << next_pos;
                        } else {
                            skip_prefix = next_pos - 64;
                            break;
                        }
                    }
                }
                mode = if fstart < block + 64 {
                    FieldMode::UnquotedVerbatim {
                        start: fstart,
                        has_na: false,
                    }
                } else {
                    FieldMode::Start
                };
                block += 64;
                continue;
            }
        }

        while cursor < 64 {
            let active = !0u64 << cursor;
            match mode {
                FieldMode::QuotedVerbatim {
                    content_start,
                    mut has_na,
                } => {
                    let q_rem = masks.quotes & active;
                    if q_rem == 0 {
                        has_na |= range_has_na(masks.non_ascii, cursor, 64);
                        mode = FieldMode::QuotedVerbatim {
                            content_start,
                            has_na,
                        };
                        break;
                    }
                    let q_pos = q_rem.trailing_zeros() as usize;
                    let q_abs = block + q_pos;
                    has_na |= range_has_na(masks.non_ascii, cursor, q_pos);

                    if q_abs + 1 < n && src[q_abs + 1] == b'"' {
                        let esc = sink.begin_escaped();
                        sink.append_escaped(&src[content_start..q_abs]);
                        sink.append_escaped_byte(b'"');
                        mode = FieldMode::QuotedEscaped {
                            esc,
                            raw_start: content_start,
                            seg_start: q_abs + 2,
                            has_na,
                        };
                        if q_pos + 2 < 64 {
                            cursor = q_pos + 2;
                        } else {
                            skip_prefix = (q_pos + 2) - 64;
                            break;
                        }
                    } else if q_abs + 1 == n {
                        if ncols == 0 && content_start == q_abs {
                            sink.discard_row(row_token);
                        } else {
                            emit_verbatim(
                                sink,
                                src,
                                content_start,
                                q_abs,
                                has_na,
                                &mut utf16_shrink,
                            );
                            ncols += 1;
                            sink.finish_row(row_token, ncols);
                        }
                        return STATUS_OK;
                    } else {
                        let nb = src[q_abs + 1];
                        if nb == b',' {
                            emit_verbatim(
                                sink,
                                src,
                                content_start,
                                q_abs,
                                has_na,
                                &mut utf16_shrink,
                            );
                            ncols += 1;
                            mode = FieldMode::Start;
                            if q_pos + 2 < 64 {
                                cursor = q_pos + 2;
                            } else {
                                skip_prefix = (q_pos + 2) - 64;
                                break;
                            }
                        } else if nb == b'\r' || nb == b'\n' {
                            let adv = eol_len(src, q_abs + 1);
                            if ncols == 0 && content_start == q_abs {
                                sink.discard_row(row_token);
                            } else {
                                emit_verbatim(
                                    sink,
                                    src,
                                    content_start,
                                    q_abs,
                                    has_na,
                                    &mut utf16_shrink,
                                );
                                ncols += 1;
                                sink.finish_row(row_token, ncols);
                            }
                            row_token = sink.begin_row();
                            ncols = 0;
                            mode = FieldMode::Start;
                            let next = q_pos + 1 + adv;
                            if next < 64 {
                                cursor = next;
                            } else {
                                skip_prefix = next - 64;
                                break;
                            }
                        } else {
                            let esc = sink.begin_escaped();
                            sink.append_escaped(&src[content_start..q_abs]);
                            mode = FieldMode::UnquotedTailEscaped {
                                esc,
                                raw_start: content_start,
                                seg_start: q_abs + 1,
                                has_na,
                            };
                            if q_pos + 1 < 64 {
                                cursor = q_pos + 1;
                            } else {
                                break;
                            }
                        }
                    }
                }
                FieldMode::QuotedEscaped {
                    esc,
                    raw_start,
                    mut seg_start,
                    mut has_na,
                } => {
                    let mut q_rem = masks.quotes & active;
                    loop {
                        if q_rem == 0 {
                            has_na |= range_has_na(masks.non_ascii, cursor, 64);
                            mode = FieldMode::QuotedEscaped {
                                esc,
                                raw_start,
                                seg_start,
                                has_na,
                            };
                            cursor = 64;
                            break;
                        }
                        let q_pos = q_rem.trailing_zeros() as usize;
                        let q_abs = block + q_pos;
                        has_na |= range_has_na(masks.non_ascii, cursor, q_pos);
                        sink.append_escaped(&src[seg_start..q_abs]);

                        if q_abs + 1 < n && src[q_abs + 1] == b'"' {
                            sink.append_escaped_byte(b'"');
                            seg_start = q_abs + 2;
                            if q_pos + 2 < 64 {
                                cursor = q_pos + 2;
                                q_rem &= !0u64 << cursor;
                            } else {
                                mode = FieldMode::QuotedEscaped {
                                    esc,
                                    raw_start,
                                    seg_start,
                                    has_na,
                                };
                                skip_prefix = (q_pos + 2) - 64;
                                cursor = 64;
                                break;
                            }
                        } else if q_abs + 1 == n {
                            track_escaped_raw_utf16::<S>(
                                src,
                                raw_start,
                                n,
                                has_na,
                                &mut utf16_shrink,
                            );
                            sink.finish_escaped(esc, has_na);
                            ncols += 1;
                            sink.finish_row(row_token, ncols);
                            return STATUS_OK;
                        } else {
                            let nb = src[q_abs + 1];
                            if nb == b',' {
                                track_escaped_raw_utf16::<S>(
                                    src,
                                    raw_start,
                                    q_abs + 1,
                                    has_na,
                                    &mut utf16_shrink,
                                );
                                sink.finish_escaped(esc, has_na);
                                ncols += 1;
                                mode = FieldMode::Start;
                                if q_pos + 2 < 64 {
                                    cursor = q_pos + 2;
                                } else {
                                    skip_prefix = (q_pos + 2) - 64;
                                    cursor = 64;
                                }
                            } else if nb == b'\r' || nb == b'\n' {
                                let adv = eol_len(src, q_abs + 1);
                                track_escaped_raw_utf16::<S>(
                                    src,
                                    raw_start,
                                    q_abs + 1,
                                    has_na,
                                    &mut utf16_shrink,
                                );
                                sink.finish_escaped(esc, has_na);
                                ncols += 1;
                                sink.finish_row(row_token, ncols);
                                row_token = sink.begin_row();
                                ncols = 0;
                                mode = FieldMode::Start;
                                let next = q_pos + 1 + adv;
                                if next < 64 {
                                    cursor = next;
                                } else {
                                    skip_prefix = next - 64;
                                    cursor = 64;
                                }
                            } else {
                                mode = FieldMode::UnquotedTailEscaped {
                                    esc,
                                    raw_start,
                                    seg_start: q_abs + 1,
                                    has_na,
                                };
                                if q_pos + 1 < 64 {
                                    cursor = q_pos + 1;
                                } else {
                                    cursor = 64;
                                }
                            }
                            break;
                        }
                    }
                }
                FieldMode::Start => {
                    let both = (masks.quotes | masks.delims) & active;
                    if both == 0 {
                        mode = FieldMode::UnquotedVerbatim {
                            start: block + cursor,
                            has_na: range_has_na(masks.non_ascii, cursor, 64),
                        };
                        break;
                    }
                    let pos = both.trailing_zeros() as usize;
                    let abs_pos = block + pos;
                    if ((masks.quotes >> pos) & 1) != 0 {
                        if pos > cursor {
                            return STATUS_ERR_UNESCAPED_QUOTE;
                        }
                        mode = FieldMode::QuotedVerbatim {
                            content_start: abs_pos + 1,
                            has_na: false,
                        };
                        if pos + 1 < 64 {
                            cursor = pos + 1;
                        } else {
                            break;
                        }
                    } else {
                        let delim = src[abs_pos];
                        if pos == cursor {
                            if delim == b',' {
                                sink.push_empty_field();
                                ncols += 1;
                                if pos + 1 < 64 {
                                    cursor = pos + 1;
                                } else {
                                    break;
                                }
                            } else {
                                let adv = eol_len(src, abs_pos);
                                if ncols > 0 {
                                    sink.push_empty_field();
                                    ncols += 1;
                                    sink.finish_row(row_token, ncols);
                                } else {
                                    sink.discard_row(row_token);
                                }
                                row_token = sink.begin_row();
                                ncols = 0;
                                if pos + adv < 64 {
                                    cursor = pos + adv;
                                } else {
                                    skip_prefix = (pos + adv) - 64;
                                    break;
                                }
                            }
                        } else {
                            let has_na = range_has_na(masks.non_ascii, cursor, pos);
                            emit_verbatim(
                                sink,
                                src,
                                block + cursor,
                                abs_pos,
                                has_na,
                                &mut utf16_shrink,
                            );
                            ncols += 1;
                            if delim == b',' {
                                if pos + 1 < 64 {
                                    cursor = pos + 1;
                                } else {
                                    break;
                                }
                            } else {
                                let adv = eol_len(src, abs_pos);
                                sink.finish_row(row_token, ncols);
                                row_token = sink.begin_row();
                                ncols = 0;
                                if pos + adv < 64 {
                                    cursor = pos + adv;
                                } else {
                                    skip_prefix = (pos + adv) - 64;
                                    break;
                                }
                            }
                        }
                    }
                }
                FieldMode::UnquotedVerbatim { start, mut has_na } => {
                    let both = (masks.quotes | masks.delims) & active;
                    if both == 0 {
                        has_na |= range_has_na(masks.non_ascii, cursor, 64);
                        mode = FieldMode::UnquotedVerbatim { start, has_na };
                        break;
                    }
                    let pos = both.trailing_zeros() as usize;
                    let abs_pos = block + pos;
                    if ((masks.quotes >> pos) & 1) != 0 {
                        return STATUS_ERR_UNESCAPED_QUOTE;
                    }
                    has_na |= range_has_na(masks.non_ascii, cursor, pos);
                    emit_verbatim(sink, src, start, abs_pos, has_na, &mut utf16_shrink);
                    ncols += 1;
                    mode = FieldMode::Start;
                    let delim = src[abs_pos];
                    if delim == b',' {
                        if pos + 1 < 64 {
                            cursor = pos + 1;
                        } else {
                            break;
                        }
                    } else {
                        let adv = eol_len(src, abs_pos);
                        sink.finish_row(row_token, ncols);
                        row_token = sink.begin_row();
                        ncols = 0;
                        if pos + adv < 64 {
                            cursor = pos + adv;
                        } else {
                            skip_prefix = (pos + adv) - 64;
                            break;
                        }
                    }
                }
                FieldMode::UnquotedTailEscaped {
                    esc,
                    raw_start,
                    seg_start,
                    mut has_na,
                } => {
                    let both = (masks.quotes | masks.delims) & active;
                    if both == 0 {
                        has_na |= range_has_na(masks.non_ascii, cursor, 64);
                        mode = FieldMode::UnquotedTailEscaped {
                            esc,
                            raw_start,
                            seg_start,
                            has_na,
                        };
                        break;
                    }
                    let pos = both.trailing_zeros() as usize;
                    let abs_pos = block + pos;
                    if ((masks.quotes >> pos) & 1) != 0 {
                        return STATUS_ERR_UNESCAPED_QUOTE;
                    }
                    has_na |= range_has_na(masks.non_ascii, cursor, pos);
                    sink.append_escaped(&src[seg_start..abs_pos]);
                    track_escaped_raw_utf16::<S>(src, raw_start, abs_pos, has_na, &mut utf16_shrink);
                    let delim = src[abs_pos];
                    if delim == b',' {
                        sink.finish_escaped(esc, has_na);
                        ncols += 1;
                        mode = FieldMode::Start;
                        if pos + 1 < 64 {
                            cursor = pos + 1;
                        } else {
                            break;
                        }
                    } else {
                        let adv = eol_len(src, abs_pos);
                        if ncols == 0 && sink.escaped_len(esc) == 0 {
                            sink.discard_escaped(esc);
                            sink.discard_row(row_token);
                        } else {
                            sink.finish_escaped(esc, has_na);
                            ncols += 1;
                            sink.finish_row(row_token, ncols);
                        }
                        row_token = sink.begin_row();
                        ncols = 0;
                        mode = FieldMode::Start;
                        if pos + adv < 64 {
                            cursor = pos + adv;
                        } else {
                            skip_prefix = (pos + adv) - 64;
                            break;
                        }
                    }
                }
            }
        }
        block += 64;
    }

    // Scalar tail for the remaining `< 64` bytes (plus any `skip_prefix` <= 2).
    let mut i = block + skip_prefix;
    loop {
        match mode {
            FieldMode::Start => {
                if i >= n {
                    if ncols > 0 {
                        sink.push_empty_field();
                        ncols += 1;
                        sink.finish_row(row_token, ncols);
                    } else {
                        sink.discard_row(row_token);
                    }
                    return STATUS_OK;
                }
                let b = src[i];
                match b {
                    b',' => {
                        sink.push_empty_field();
                        ncols += 1;
                        i += 1;
                    }
                    b'\r' | b'\n' => {
                        let adv = eol_len(src, i);
                        if ncols > 0 {
                            sink.push_empty_field();
                            ncols += 1;
                            sink.finish_row(row_token, ncols);
                        } else {
                            sink.discard_row(row_token);
                        }
                        row_token = sink.begin_row();
                        ncols = 0;
                        i += adv;
                    }
                    b'"' => {
                        mode = FieldMode::QuotedVerbatim {
                            content_start: i + 1,
                            has_na: false,
                        };
                        i += 1;
                    }
                    _ => {
                        mode = FieldMode::UnquotedVerbatim {
                            start: i,
                            has_na: false,
                        };
                    }
                }
            }
            FieldMode::UnquotedVerbatim { start, mut has_na } => {
                while i < n {
                    let b = src[i];
                    if b == b'"' {
                        return STATUS_ERR_UNESCAPED_QUOTE;
                    }
                    if b == b',' || b == b'\r' || b == b'\n' {
                        emit_verbatim(sink, src, start, i, has_na, &mut utf16_shrink);
                        ncols += 1;
                        mode = FieldMode::Start;
                        if b == b',' {
                            i += 1;
                        } else {
                            let adv = eol_len(src, i);
                            sink.finish_row(row_token, ncols);
                            row_token = sink.begin_row();
                            ncols = 0;
                            i += adv;
                        }
                        break;
                    }
                    if b >= 0x80 {
                        has_na = true;
                    }
                    i += 1;
                }
                if i == n && matches!(mode, FieldMode::UnquotedVerbatim { .. }) {
                    emit_verbatim(sink, src, start, n, has_na, &mut utf16_shrink);
                    ncols += 1;
                    sink.finish_row(row_token, ncols);
                    return STATUS_OK;
                }
            }
            FieldMode::QuotedVerbatim {
                content_start,
                mut has_na,
            } => {
                while i < n {
                    let b = src[i];
                    if b == b'"' {
                        if i + 1 == n {
                            if ncols == 0 && content_start == i {
                                sink.discard_row(row_token);
                            } else {
                                emit_verbatim(
                                    sink,
                                    src,
                                    content_start,
                                    i,
                                    has_na,
                                    &mut utf16_shrink,
                                );
                                ncols += 1;
                                sink.finish_row(row_token, ncols);
                            }
                            return STATUS_OK;
                        }
                        let nb = src[i + 1];
                        if nb == b',' {
                            emit_verbatim(sink, src, content_start, i, has_na, &mut utf16_shrink);
                            ncols += 1;
                            mode = FieldMode::Start;
                            i += 2;
                            break;
                        } else if nb == b'\r' || nb == b'\n' {
                            let adv = eol_len(src, i + 1);
                            if ncols == 0 && content_start == i {
                                sink.discard_row(row_token);
                            } else {
                                emit_verbatim(
                                    sink,
                                    src,
                                    content_start,
                                    i,
                                    has_na,
                                    &mut utf16_shrink,
                                );
                                ncols += 1;
                                sink.finish_row(row_token, ncols);
                            }
                            row_token = sink.begin_row();
                            ncols = 0;
                            mode = FieldMode::Start;
                            i += 1 + adv;
                            break;
                        } else if nb == b'"' {
                            let esc = sink.begin_escaped();
                            sink.append_escaped(&src[content_start..i]);
                            sink.append_escaped_byte(b'"');
                            mode = FieldMode::QuotedEscaped {
                                esc,
                                raw_start: content_start,
                                seg_start: i + 2,
                                has_na,
                            };
                            i += 2;
                            break;
                        } else {
                            let esc = sink.begin_escaped();
                            sink.append_escaped(&src[content_start..i]);
                            mode = FieldMode::UnquotedTailEscaped {
                                esc,
                                raw_start: content_start,
                                seg_start: i + 1,
                                has_na,
                            };
                            i += 1;
                            break;
                        }
                    }
                    if b >= 0x80 {
                        has_na = true;
                    }
                    i += 1;
                }
                if i == n && matches!(mode, FieldMode::QuotedVerbatim { .. }) {
                    return STATUS_ERR_UNCLOSED_QUOTE;
                }
            }
            FieldMode::QuotedEscaped {
                esc,
                raw_start,
                mut seg_start,
                mut has_na,
            } => {
                while i < n {
                    let b = src[i];
                    if b == b'"' {
                        sink.append_escaped(&src[seg_start..i]);
                        if i + 1 < n && src[i + 1] == b'"' {
                            sink.append_escaped_byte(b'"');
                            seg_start = i + 2;
                            i += 2;
                        } else {
                            mode = FieldMode::UnquotedTailEscaped {
                                esc,
                                raw_start,
                                seg_start: i + 1,
                                has_na,
                            };
                            i += 1;
                            break;
                        }
                    } else {
                        if b >= 0x80 {
                            has_na = true;
                        }
                        i += 1;
                    }
                }
                if i == n && matches!(mode, FieldMode::QuotedEscaped { .. }) {
                    return STATUS_ERR_UNCLOSED_QUOTE;
                }
            }
            FieldMode::UnquotedTailEscaped {
                esc,
                raw_start,
                seg_start,
                mut has_na,
            } => {
                while i < n {
                    let b = src[i];
                    if b == b'"' {
                        return STATUS_ERR_UNESCAPED_QUOTE;
                    }
                    if b == b',' || b == b'\r' || b == b'\n' {
                        sink.append_escaped(&src[seg_start..i]);
                        track_escaped_raw_utf16::<S>(src, raw_start, i, has_na, &mut utf16_shrink);
                        if b == b',' {
                            sink.finish_escaped(esc, has_na);
                            ncols += 1;
                            mode = FieldMode::Start;
                            i += 1;
                        } else {
                            let adv = eol_len(src, i);
                            if ncols == 0 && sink.escaped_len(esc) == 0 {
                                sink.discard_escaped(esc);
                                sink.discard_row(row_token);
                            } else {
                                sink.finish_escaped(esc, has_na);
                                ncols += 1;
                                sink.finish_row(row_token, ncols);
                            }
                            row_token = sink.begin_row();
                            ncols = 0;
                            mode = FieldMode::Start;
                            i += adv;
                        }
                        break;
                    }
                    if b >= 0x80 {
                        has_na = true;
                    }
                    i += 1;
                }
                if i == n && matches!(mode, FieldMode::UnquotedTailEscaped { .. }) {
                    sink.append_escaped(&src[seg_start..n]);
                    if ncols == 0 && sink.escaped_len(esc) == 0 {
                        sink.discard_escaped(esc);
                        sink.discard_row(row_token);
                    } else {
                        sink.finish_escaped(esc, has_na);
                        ncols += 1;
                        sink.finish_row(row_token, ncols);
                    }
                    return STATUS_OK;
                }
            }
        }
    }
}

pub fn parse_hybrid(src: &[u8]) -> CsvParseResult {
    let mut sink = HybridSink::new(src.len());
    let status = parse_csv_core(src, &mut sink);
    if status != STATUS_OK {
        return CsvParseResult::error(status);
    }
    CsvParseResult {
        status: STATUS_OK,
        rows: sink.rows,
        data: sink.data,
        meta: sink.meta,
    }
}

pub fn parse_bytes(src: &[u8]) -> CsvParseResult {
    let mut sink = ContiguousSink::new(src.len());
    let status = parse_csv_core(src, &mut sink);
    if status != STATUS_OK {
        return CsvParseResult::error(status);
    }
    CsvParseResult {
        status: STATUS_OK,
        rows: sink.rows,
        data: sink.data,
        meta: sink.meta,
    }
}

/// Consumes an externally populated `CsvInputBuffer` (`len` bytes) and parses in hybrid mode.
pub fn parse_owned_input(mut input: CsvInputBuffer, len: usize) -> CsvParseResult {
    assert!(len <= input.buf.capacity(), "len exceeds buffer capacity");
    // SAFETY: Caller wrote `0..len` UTF-8 bytes into `input.buf` before calling.
    unsafe { input.buf.set_len(len) };
    parse_hybrid(&input.buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_hybrid(raw: &str) -> Result<Vec<Vec<String>>, u8> {
        let res = parse_hybrid(raw.as_bytes());
        if res.status != STATUS_OK {
            return Err(res.status);
        }
        let raw_u16: Vec<u16> = raw.encode_utf16().collect();
        let unesc_str = String::from_utf8(res.data).expect("valid utf8");
        let unesc_u16: Vec<u16> = unesc_str.encode_utf16().collect();
        let mut out = Vec::with_capacity(res.rows as usize);
        let mut m = 0usize;
        let mut upos = 0usize;
        for _ in 0..res.rows {
            let ncols = res.meta[m] as usize;
            m += 1;
            let mut row = Vec::with_capacity(ncols);
            for _ in 0..ncols {
                let start = res.meta[m] as usize;
                let lf = res.meta[m + 1];
                m += 2;
                let len = (lf & LEN_MASK) as usize;
                if (lf & ESCAPED_FLAG) != 0 {
                    row.push(String::from_utf16(&unesc_u16[upos..upos + len]).unwrap());
                    upos += len;
                } else if len == 0 {
                    row.push(String::new());
                } else {
                    row.push(String::from_utf16(&raw_u16[start..start + len]).unwrap());
                }
            }
            out.push(row);
        }
        assert_eq!(m, res.meta.len());
        assert_eq!(upos, unesc_u16.len());
        Ok(out)
    }

    fn decode_bytes(raw: &[u8]) -> Result<Vec<Vec<String>>, u8> {
        let res = parse_bytes(raw);
        if res.status != STATUS_OK {
            return Err(res.status);
        }
        let all_str = String::from_utf8(res.data).expect("valid utf8");
        let all_u16: Vec<u16> = all_str.encode_utf16().collect();
        let mut out = Vec::with_capacity(res.rows as usize);
        let mut m = 0usize;
        let mut pos = 0usize;
        for _ in 0..res.rows {
            let ncols = res.meta[m] as usize;
            m += 1;
            let mut row = Vec::with_capacity(ncols);
            for _ in 0..ncols {
                let len = res.meta[m] as usize;
                m += 1;
                row.push(String::from_utf16(&all_u16[pos..pos + len]).unwrap());
                pos += len;
            }
            out.push(row);
        }
        assert_eq!(m, res.meta.len());
        assert_eq!(pos, all_u16.len());
        Ok(out)
    }

    #[test]
    fn test_csv_basic_and_edge_cases() {
        let cases: &[(&str, Vec<Vec<&str>>)] = &[
            ("", vec![]),
            ("\u{feff}", vec![]),
            ("\u{feff}\n", vec![]),
            ("\u{feff}a,b\n1,2", vec![vec!["a", "b"], vec!["1", "2"]]),
            ("\u{feff}\u{feff}a", vec![vec!["\u{feff}a"]]),
            ("\n\r\n\r", vec![]),
            ("\"\"", vec![]),
            ("\"\"\n\"\"", vec![]),
            ("a\n\"\"\nb", vec![vec!["a"], vec!["b"]]),
            (",", vec![vec!["", ""]]),
            ("\"\",", vec![vec!["", ""]]),
            (",\n,", vec![vec!["", ""], vec!["", ""]]),
            ("a,", vec![vec!["a", ""]]),
            ("\"\"\"\"", vec![vec!["\""]]),
            ("\"\"a", vec![vec!["a"]]),
            ("\"abc\"def,g", vec![vec!["abcdef", "g"]]),
            ("\"a\"\"b\"c,d", vec![vec!["a\"bc", "d"]]),
            ("a\r\nb\rc\nd", vec![vec!["a"], vec!["b"], vec!["c"], vec!["d"]]),
            ("a\r\r\nb", vec![vec!["a"], vec!["b"]]),
            (
                "\"line1\r\nline2, \"\"q\"\"\",ok",
                vec![vec!["line1\r\nline2, \"q\"", "ok"]],
            ),
            (
                "\u{feff}\"🚀\"\"✨\"x,日本語,0123456789abcde🚀\n\"a,b\",plain",
                vec![
                    vec!["🚀\"✨x", "日本語", "0123456789abcde🚀"],
                    vec!["a,b", "plain"],
                ],
            ),
        ];

        for (input, expected) in cases {
            let exp: Vec<Vec<String>> = expected
                .iter()
                .map(|r| r.iter().map(|s| (*s).to_string()).collect())
                .collect();
            assert_eq!(decode_hybrid(input), Ok(exp.clone()), "hybrid failed for {input:?}");
            assert_eq!(
                decode_bytes(input.as_bytes()),
                Ok(exp),
                "bytes failed for {input:?}"
            );
        }
    }

    #[test]
    fn test_csv_64_byte_boundary_straddling() {
        // Exercise `,`, `""`, `\r\n`, closing `"`, post-quote tail, and multi-byte UTF-8 across byte 62..66
        for pad in 0..=80 {
            let prefix = "x".repeat(pad);
            let csv_crlf = format!("{prefix},a\r\nb");
            assert_eq!(
                decode_hybrid(&csv_crlf),
                Ok(vec![vec![prefix.clone(), "a".into()], vec!["b".into()]]),
                "pad={pad}"
            );

            let csv_dbl = format!("\"{prefix}\"\"y\",z");
            assert_eq!(
                decode_hybrid(&csv_dbl),
                Ok(vec![vec![format!("{prefix}\"y"), "z".into()]]),
                "dbl pad={pad}"
            );

            let csv_q_crlf = format!("\"{prefix}\"\r\n\"next\"");
            let exp_q_crlf = if pad == 0 {
                vec![vec!["next".into()]]
            } else {
                vec![vec![prefix.clone()], vec!["next".into()]]
            };
            assert_eq!(decode_hybrid(&csv_q_crlf), Ok(exp_q_crlf), "qcrlf pad={pad}");

            let csv_tail = format!("\"{prefix}\"tail,🚀");
            assert_eq!(
                decode_hybrid(&csv_tail),
                Ok(vec![vec![format!("{prefix}tail"), "🚀".into()]]),
                "tail pad={pad}"
            );

            let csv_utf8 = format!("\"{prefix}🚀\"\"✨\",{prefix}日本語");
            assert_eq!(
                decode_hybrid(&csv_utf8),
                Ok(vec![vec![format!("{prefix}🚀\"✨"), format!("{prefix}日本語")]]),
                "utf8 pad={pad}"
            );
        }
    }

    #[test]
    fn test_csv_errors_and_invalid_utf8_bytes() {
        let unescaped = ["a\"b", " \"a\"", "\"a\"b\"c\"", "\"a\"b\"c", "0123456789abcdef\"x"];
        for input in unescaped {
            assert_eq!(decode_hybrid(input), Err(STATUS_ERR_UNESCAPED_QUOTE));
            assert_eq!(decode_bytes(input.as_bytes()), Err(STATUS_ERR_UNESCAPED_QUOTE));
        }
        let unclosed = ["\"", "\"abc", "\"\"\"", "a,\"b", "\"a\"\"b", "\"0123456789abcdef"];
        for input in unclosed {
            assert_eq!(decode_hybrid(input), Err(STATUS_ERR_UNCLOSED_QUOTE));
            assert_eq!(decode_bytes(input.as_bytes()), Err(STATUS_ERR_UNCLOSED_QUOTE));
        }

        let bad = [b'a', 0xff, b',', b'"', 0xf0, 0x9f, b'"', b'"', b'x', b'"'];
        let parsed = decode_bytes(&bad).expect("valid csv syntax with invalid utf8");
        assert_eq!(parsed, vec![vec!["a\u{fffd}".to_string(), "\u{fffd}\"x".to_string()]]);
    }
}
