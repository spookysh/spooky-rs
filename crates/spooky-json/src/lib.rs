//! Tiny zero-dependency arena JSON parser and SIMD-accelerated string escaper for pure WASM kernels.
//! Avoids pulling `serde`, `serde_json`, `core::num::dec2flt`, and per-node heap allocations into `.wasm`.

use spooky_simd as simd;

const OWNED_BIT: u32 = 0x8000_0000;
const LEN_MASK: u32 = 0x7fff_ffff;
const MAX_JSON_DEPTH: usize = 64;

#[derive(Clone, Copy)]
pub struct StrRef {
    start: u32,
    len_and_flag: u32,
}

impl StrRef {
    #[inline]
    fn borrowed(start: u32, len: u32) -> Self {
        Self {
            start,
            len_and_flag: len,
        }
    }

    #[inline]
    fn owned(start: u32, len: u32) -> Self {
        Self {
            start,
            len_and_flag: len | OWNED_BIT,
        }
    }

    #[inline]
    fn len(self) -> usize {
        (self.len_and_flag & LEN_MASK) as usize
    }
}

#[derive(Clone, Copy)]
pub enum JsonVal {
    Null,
    Bool(bool),
    Float(f64),
    Int(i64),
    Str(StrRef),
    Arr(u32, u32),
    Obj(u32, u32),
}

pub struct JsonDoc<'a> {
    src: &'a str,
    arena_str: String,
    vals: Vec<JsonVal>,
    pairs: Vec<(StrRef, JsonVal)>,
    root: JsonVal,
}

impl<'a> JsonDoc<'a> {
    #[inline]
    pub fn root(&self) -> JsonRef<'_, 'a> {
        JsonRef {
            doc: self,
            val: self.root,
        }
    }

    #[inline]
    fn str_val(&self, r: StrRef) -> &str {
        let start = r.start as usize;
        let len = r.len();
        if (r.len_and_flag & OWNED_BIT) != 0 {
            &self.arena_str[start..start + len]
        } else {
            &self.src[start..start + len]
        }
    }
}

#[derive(Clone, Copy)]
pub struct JsonRef<'d, 'a> {
    doc: &'d JsonDoc<'a>,
    val: JsonVal,
}

#[derive(Clone, Copy)]
pub struct JsonArray<'d, 'a> {
    doc: &'d JsonDoc<'a>,
    slice: &'d [JsonVal],
}

impl<'d, 'a> JsonArray<'d, 'a> {
    #[inline]
    pub fn len(&self) -> usize {
        self.slice.len()
    }

    #[inline]
    pub fn get(&self, idx: usize) -> Option<JsonRef<'d, 'a>> {
        self.slice.get(idx).map(|&val| JsonRef {
            doc: self.doc,
            val,
        })
    }

    #[inline]
    pub fn first(&self) -> Option<JsonRef<'d, 'a>> {
        self.get(0)
    }

    #[inline]
    pub fn last(&self) -> Option<JsonRef<'d, 'a>> {
        self.slice.last().map(|&val| JsonRef {
            doc: self.doc,
            val,
        })
    }

    #[inline]
    pub fn iter(&self) -> JsonArrayIter<'d, 'a> {
        JsonArrayIter {
            doc: self.doc,
            iter: self.slice.iter(),
        }
    }
}

pub struct JsonArrayIter<'d, 'a> {
    doc: &'d JsonDoc<'a>,
    iter: core::slice::Iter<'d, JsonVal>,
}

impl<'d, 'a> Iterator for JsonArrayIter<'d, 'a> {
    type Item = JsonRef<'d, 'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.iter.next().map(|&val| JsonRef {
            doc: self.doc,
            val,
        })
    }
}

impl<'d, 'a> IntoIterator for JsonArray<'d, 'a> {
    type Item = JsonRef<'d, 'a>;
    type IntoIter = JsonArrayIter<'d, 'a>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

#[derive(Clone, Copy)]
pub struct JsonObject<'d, 'a> {
    doc: &'d JsonDoc<'a>,
    slice: &'d [(StrRef, JsonVal)],
}

impl<'d, 'a> JsonObject<'d, 'a> {
    #[inline]
    pub fn len(&self) -> usize {
        self.slice.len()
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.slice.is_empty()
    }

    #[inline]
    pub fn iter(&self) -> JsonObjectIter<'d, 'a> {
        JsonObjectIter {
            doc: self.doc,
            iter: self.slice.iter(),
        }
    }
}

pub struct JsonObjectIter<'d, 'a> {
    doc: &'d JsonDoc<'a>,
    iter: core::slice::Iter<'d, (StrRef, JsonVal)>,
}

impl<'d, 'a> Iterator for JsonObjectIter<'d, 'a> {
    type Item = (&'d str, JsonRef<'d, 'a>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        self.iter.next().map(|&(k, val)| {
            (
                self.doc.str_val(k),
                JsonRef {
                    doc: self.doc,
                    val,
                },
            )
        })
    }
}

impl<'d, 'a> IntoIterator for JsonObject<'d, 'a> {
    type Item = (&'d str, JsonRef<'d, 'a>);
    type IntoIter = JsonObjectIter<'d, 'a>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'d, 'a> JsonRef<'d, 'a> {
    #[inline]
    pub fn as_str(&self) -> Option<&'d str> {
        match self.val {
            JsonVal::Str(r) => Some(self.doc.str_val(r)),
            _ => None,
        }
    }

    #[inline]
    pub fn as_bool(&self) -> Option<bool> {
        match self.val {
            JsonVal::Bool(b) => Some(b),
            _ => None,
        }
    }

    #[inline]
    pub fn as_u64(&self) -> Option<u64> {
        match self.val {
            JsonVal::Int(n) if n >= 0 => Some(n as u64),
            _ => None,
        }
    }

    #[inline]
    pub fn as_i64(&self) -> Option<i64> {
        match self.val {
            JsonVal::Int(n) => Some(n),
            _ => None,
        }
    }

    #[inline]
    pub fn as_f64(&self) -> Option<f64> {
        match self.val {
            JsonVal::Int(n) => Some(n as f64),
            JsonVal::Float(f) => Some(f),
            _ => None,
        }
    }

    #[inline]
    pub fn as_array(&self) -> Option<JsonArray<'d, 'a>> {
        match self.val {
            JsonVal::Arr(start, end) => Some(JsonArray {
                doc: self.doc,
                slice: &self.doc.vals[start as usize..end as usize],
            }),
            _ => None,
        }
    }

    #[inline]
    pub fn as_object(&self) -> Option<JsonObject<'d, 'a>> {
        match self.val {
            JsonVal::Obj(start, end) => Some(JsonObject {
                doc: self.doc,
                slice: &self.doc.pairs[start as usize..end as usize],
            }),
            _ => None,
        }
    }

    #[inline]
    pub fn is_object(&self) -> bool {
        matches!(self.val, JsonVal::Obj(_, _))
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<JsonRef<'d, 'a>> {
        let JsonVal::Obj(start, end) = self.val else {
            return None;
        };
        let key_bytes = key.as_bytes();
        let key_len = key_bytes.len();
        let key_len_u32 = key_len as u32;
        let src_bytes = self.doc.src.as_bytes();
        for &(k, v) in self.doc.pairs[start as usize..end as usize].iter().rev() {
            // Fast path: 99.9% of JSON object keys are borrowed (OWNED_BIT == 0), so
            // `k.len_and_flag == key_len_u32` checks BOTH borrowed AND exact length in one cmp!
            if k.len_and_flag == key_len_u32 {
                let s = k.start as usize;
                if &src_bytes[s..s + key_len] == key_bytes {
                    return Some(JsonRef {
                        doc: self.doc,
                        val: v,
                    });
                }
            } else if k.len() == key_len
                && self.doc.arena_str.as_bytes()[k.start as usize..k.start as usize + key_len]
                    == *key_bytes
            {
                return Some(JsonRef {
                    doc: self.doc,
                    val: v,
                });
            }
        }
        None
    }

    #[inline]
    pub fn is_null(&self) -> bool {
        matches!(self.val, JsonVal::Null)
    }

    #[inline]
    fn write_str_ref(&self, r: StrRef, out: &mut String) {
        let start = r.start as usize;
        let len = r.len();
        if (r.len_and_flag & OWNED_BIT) == 0 {
            // SAFETY/INVARIANT: Borrowed `StrRef`s only exist when `parse_string_body` verified
            // zero `"`, `\`, or `< 0x20` bytes inside `src[start..start + len]`.
            out.reserve(len + 2);
            out.push('"');
            out.push_str(&self.doc.src[start..start + len]);
            out.push('"');
        } else {
            push_json_str(out, &self.doc.arena_str[start..start + len]);
        }
    }

    /// Serializes this JSON value deterministically into `out` (non-generic fast path).
    pub fn write_json(&self, out: &mut String) {
        match self.val {
            JsonVal::Null => out.push_str("null"),
            JsonVal::Bool(true) => out.push_str("true"),
            JsonVal::Bool(false) => out.push_str("false"),
            JsonVal::Int(n) => push_json_i64(out, n),
            JsonVal::Float(f) => push_json_f64(out, f),
            JsonVal::Str(r) => self.write_str_ref(r, out),
            JsonVal::Arr(start, end) => {
                out.push('[');
                for (i, &val) in self.doc.vals[start as usize..end as usize].iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    JsonRef { doc: self.doc, val }.write_json(out);
                }
                out.push(']');
            }
            JsonVal::Obj(start, end) => {
                out.push('{');
                for (i, &(k, val)) in self.doc.pairs[start as usize..end as usize].iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    self.write_str_ref(k, out);
                    out.push(':');
                    JsonRef { doc: self.doc, val }.write_json(out);
                }
                out.push('}');
            }
        }
    }

    /// Serializes this JSON value into a compact `String`.
    pub fn to_json_string(&self) -> String {
        let mut out = String::with_capacity(64);
        self.write_json(&mut out);
        out
    }

    /// Serializes this JSON value into `out`, transforming every JSON string value (not object keys)
    /// through `map_str`.
    pub fn write_json_mapped_strings<F>(&self, out: &mut String, map_str: &mut F)
    where
        F: FnMut(&str) -> std::borrow::Cow<'_, str>,
    {
        match self.val {
            JsonVal::Null => out.push_str("null"),
            JsonVal::Bool(true) => out.push_str("true"),
            JsonVal::Bool(false) => out.push_str("false"),
            JsonVal::Int(n) => push_json_i64(out, n),
            JsonVal::Float(f) => push_json_f64(out, f),
            JsonVal::Str(r) => {
                let mapped = map_str(self.doc.str_val(r));
                push_json_str(out, &mapped);
            }
            JsonVal::Arr(start, end) => {
                out.push('[');
                for (i, &val) in self.doc.vals[start as usize..end as usize].iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    JsonRef { doc: self.doc, val }.write_json_mapped_strings(out, map_str);
                }
                out.push(']');
            }
            JsonVal::Obj(start, end) => {
                out.push('{');
                for (i, &(k, val)) in self.doc.pairs[start as usize..end as usize].iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    self.write_str_ref(k, out);
                    out.push(':');
                    JsonRef { doc: self.doc, val }.write_json_mapped_strings(out, map_str);
                }
                out.push('}');
            }
        }
    }
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    depth: usize,
    arena_str: String,
    vals: Vec<JsonVal>,
    pairs: Vec<(StrRef, JsonVal)>,
    scratch_vals: Vec<JsonVal>,
    scratch_pairs: Vec<(StrRef, JsonVal)>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        let n = src.len();
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            depth: 0,
            arena_str: String::new(),
            vals: Vec::with_capacity((n / 24).clamp(16, 4096)),
            pairs: Vec::with_capacity((n / 16).clamp(16, 4096)),
            scratch_vals: Vec::with_capacity(64),
            scratch_pairs: Vec::with_capacity(64),
        }
    }

    #[inline]
    fn skip_ws(&mut self) {
        if let Some(&b) = self.bytes.get(self.pos) {
            if b <= b' ' && matches!(b, b' ' | b'\t' | b'\n' | b'\r') {
                self.pos = simd::skip_json_ws(self.bytes, self.pos);
            }
        }
    }

    fn parse_value(&mut self) -> Option<JsonVal> {
        self.skip_ws();
        let b = *self.bytes.get(self.pos)?;
        match b {
            b'"' => {
                self.pos += 1;
                self.parse_string_body().map(JsonVal::Str)
            }
            b'{' => self.parse_object(),
            b'[' => self.parse_array(),
            b't' => {
                if self.bytes.get(self.pos..self.pos + 4) == Some(b"true") {
                    self.pos += 4;
                    Some(JsonVal::Bool(true))
                } else {
                    None
                }
            }
            b'f' => {
                if self.bytes.get(self.pos..self.pos + 5) == Some(b"false") {
                    self.pos += 5;
                    Some(JsonVal::Bool(false))
                } else {
                    None
                }
            }
            b'n' => {
                if self.bytes.get(self.pos..self.pos + 4) == Some(b"null") {
                    self.pos += 4;
                    Some(JsonVal::Null)
                } else {
                    None
                }
            }
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => None,
        }
    }

    #[inline]
    fn parse_string(&mut self) -> Option<StrRef> {
        if *self.bytes.get(self.pos)? != b'"' {
            return None;
        }
        self.pos += 1;
        self.parse_string_body()
    }

    fn parse_string_body(&mut self) -> Option<StrRef> {
        let start = self.pos;

        let rel = simd::find_json_str_special(&self.bytes[self.pos..])?;
        self.pos += rel;
        let b = self.bytes[self.pos];
        if b == b'"' {
            let len = self.pos - start;
            self.pos += 1;
            return Some(StrRef::borrowed(start as u32, len as u32));
        }
        if b < 0x20 {
            return None;
        }

        // Escape present: copy clean prefix into `arena_str` and decode rest.
        let out_start = self.arena_str.len();
        self.arena_str.push_str(&self.src[start..self.pos]);
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'"' {
                let out_len = self.arena_str.len() - out_start;
                if out_len > LEN_MASK as usize {
                    return None;
                }
                self.pos += 1;
                return Some(StrRef::owned(out_start as u32, out_len as u32));
            }
            if b == b'\\' {
                self.pos += 1;
                let esc = *self.bytes.get(self.pos)?;
                self.pos += 1;
                match esc {
                    b'"' => self.arena_str.push('"'),
                    b'\\' => self.arena_str.push('\\'),
                    b'/' => self.arena_str.push('/'),
                    b'b' => self.arena_str.push('\u{0008}'),
                    b'f' => self.arena_str.push('\u{000C}'),
                    b'n' => self.arena_str.push('\n'),
                    b'r' => self.arena_str.push('\r'),
                    b't' => self.arena_str.push('\t'),
                    b'u' => {
                        let u1 = self.parse_hex4()?;
                        if (0xD800..=0xDBFF).contains(&u1) {
                            if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                self.pos += 2;
                                let u2 = self.parse_hex4()?;
                                if (0xDC00..=0xDFFF).contains(&u2) {
                                    let cp = 0x10000
                                        + (((u1 as u32 - 0xD800) << 10) | (u2 as u32 - 0xDC00));
                                    self.arena_str.push(char::from_u32(cp)?);
                                } else {
                                    return None;
                                }
                            } else {
                                return None;
                            }
                        } else if let Some(ch) = char::from_u32(u1 as u32) {
                            self.arena_str.push(ch);
                        } else {
                            return None;
                        }
                    }
                    _ => return None,
                }
            } else if b < 0x20 {
                return None;
            } else {
                let run_start = self.pos;
                let hit = simd::find_json_str_special(&self.bytes[self.pos + 1..])?;
                self.pos += 1 + hit;
                self.arena_str.push_str(&self.src[run_start..self.pos]);
            }
        }
        None
    }

    fn parse_hex4(&mut self) -> Option<u16> {
        let slice = self.bytes.get(self.pos..self.pos + 4)?;
        let mut v: u16 = 0;
        for &b in slice {
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return None,
            };
            v = (v << 4) | d;
        }
        self.pos += 4;
        Some(v)
    }

    /// Parses JSON number without pulling in `f64::from_str` (`dec2flt`).
    /// Fast-paths `<= 18` digit integers in an unchecked loop, and uses a power-of-10 LUT
    /// with binary exponentiation for floats.
    #[inline]
    fn parse_number(&mut self) -> Option<JsonVal> {
        let bytes = self.bytes;
        let n = bytes.len();
        let neg = if self.pos < n && bytes[self.pos] == b'-' {
            self.pos += 1;
            true
        } else {
            false
        };
        if self.pos >= n {
            return None;
        }
        let first = bytes[self.pos];
        let mut acc: u64 = 0;
        let mut digits = 0usize;
        let mut overflow = false;
        let mut mant: u64 = 0;
        let mut dec_exp: i32 = 0;

        if first == b'0' {
            self.pos += 1;
            // Fast path: bare `0` or `-0` followed by non-float delimiter (very common in Ghost JSON!)
            if self.pos >= n || !matches!(bytes[self.pos], b'.' | b'e' | b'E') {
                return Some(JsonVal::Int(0));
            }
        } else if first.is_ascii_digit() {
            // Unchecked fast loop for up to 18 digits (guaranteed no u64 overflow: 10^18 - 1 < i64::MAX).
            let mut p = self.pos;
            let limit = n.min(p + 18);
            while p < limit {
                let d = bytes[p].wrapping_sub(b'0');
                if d > 9 {
                    break;
                }
                acc = acc * 10 + d as u64;
                p += 1;
            }
            digits = p - self.pos;
            self.pos = p;

            // Fast path: 1..=18 digit integer not followed by more digits, '.', 'e', or 'E'!
            if self.pos >= n {
                return Some(JsonVal::Int(if neg { -(acc as i64) } else { acc as i64 }));
            }
            let next = bytes[self.pos];
            if !next.is_ascii_digit() && !matches!(next, b'.' | b'e' | b'E') {
                return Some(JsonVal::Int(if neg { -(acc as i64) } else { acc as i64 }));
            }

            // Initialize float mantissa/exponent from the digits already parsed.
            if digits <= 15 {
                mant = acc;
            } else {
                // Trim `acc` down to <= 15 significant digits for exact f64 mantissa.
                let mut m = acc;
                while m > 900_719_925_474_099 {
                    m /= 10;
                    dec_exp += 1;
                }
                mant = m;
            }

            // Continue any remaining integer digits past 18
            while self.pos < n {
                let d = bytes[self.pos].wrapping_sub(b'0');
                if d > 9 {
                    break;
                }
                let digit = d as u64;
                if !overflow {
                    if let Some(next_acc) = acc.checked_mul(10).and_then(|v| v.checked_add(digit)) {
                        acc = next_acc;
                    } else {
                        overflow = true;
                    }
                }
                if mant <= 900_719_925_474_099 {
                    mant = mant * 10 + digit;
                } else {
                    dec_exp = dec_exp.saturating_add(1);
                }
                self.pos += 1;
            }
        } else {
            return None;
        }
        let _ = digits;

        let mut is_float = false;
        if self.pos < n && bytes[self.pos] == b'.' {
            is_float = true;
            self.pos += 1;
            if self.pos >= n || !bytes[self.pos].is_ascii_digit() {
                return None;
            }
            while self.pos < n {
                let d = bytes[self.pos].wrapping_sub(b'0');
                if d > 9 {
                    break;
                }
                if mant <= 900_719_925_474_099 {
                    mant = mant * 10 + d as u64;
                    dec_exp = dec_exp.saturating_sub(1);
                }
                self.pos += 1;
            }
        }
        if self.pos < n && matches!(bytes[self.pos], b'e' | b'E') {
            is_float = true;
            self.pos += 1;
            let exp_neg = if self.pos < n && bytes[self.pos] == b'-' {
                self.pos += 1;
                true
            } else if self.pos < n && bytes[self.pos] == b'+' {
                self.pos += 1;
                false
            } else {
                false
            };
            if self.pos >= n || !bytes[self.pos].is_ascii_digit() {
                return None;
            }
            let mut exp_val: i32 = 0;
            while self.pos < n {
                let d = bytes[self.pos].wrapping_sub(b'0');
                if d > 9 {
                    break;
                }
                exp_val = exp_val.saturating_mul(10).saturating_add(d as i32);
                self.pos += 1;
            }
            dec_exp = if exp_neg {
                dec_exp.saturating_sub(exp_val)
            } else {
                dec_exp.saturating_add(exp_val)
            };
        }
        if is_float || overflow {
            let mut f = mant as f64;
            if dec_exp > 0 {
                f *= pow10_f64(dec_exp.min(308) as u32);
            } else if dec_exp < 0 {
                f /= pow10_f64((-dec_exp).min(308) as u32);
            }
            if neg {
                f = -f;
            }
            return Some(JsonVal::Float(f));
        }
        let signed = if neg {
            if acc == (i64::MAX as u64) + 1 {
                i64::MIN
            } else if acc <= i64::MAX as u64 {
                -(acc as i64)
            } else {
                return Some(JsonVal::Float(-(acc as f64)));
            }
        } else if acc <= i64::MAX as u64 {
            acc as i64
        } else {
            return Some(JsonVal::Float(acc as f64));
        };
        Some(JsonVal::Int(signed))
    }

    fn parse_array(&mut self) -> Option<JsonVal> {
        if self.depth >= MAX_JSON_DEPTH {
            return None;
        }
        self.depth += 1;
        self.pos += 1;
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos += 1;
            self.depth -= 1;
            return Some(JsonVal::Arr(0, 0));
        }
        let base = self.scratch_vals.len();
        loop {
            let item = self.parse_value()?;
            self.scratch_vals.push(item);
            self.skip_ws();
            match self.bytes.get(self.pos)? {
                b',' => self.pos += 1,
                b']' => {
                    self.pos += 1;
                    self.depth -= 1;
                    let start = self.vals.len() as u32;
                    self.vals.extend_from_slice(&self.scratch_vals[base..]);
                    self.scratch_vals.truncate(base);
                    let end = self.vals.len() as u32;
                    return Some(JsonVal::Arr(start, end));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self) -> Option<JsonVal> {
        if self.depth >= MAX_JSON_DEPTH {
            return None;
        }
        self.depth += 1;
        self.pos += 1;
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos += 1;
            self.depth -= 1;
            return Some(JsonVal::Obj(0, 0));
        }
        let base = self.scratch_pairs.len();
        loop {
            self.skip_ws();
            let k = self.parse_string()?;
            self.skip_ws();
            if *self.bytes.get(self.pos)? != b':' {
                return None;
            }
            self.pos += 1;
            let v = self.parse_value()?;
            self.scratch_pairs.push((k, v));
            self.skip_ws();
            match self.bytes.get(self.pos)? {
                b',' => self.pos += 1,
                b'}' => {
                    self.pos += 1;
                    self.depth -= 1;
                    let start = self.pairs.len() as u32;
                    self.pairs.extend_from_slice(&self.scratch_pairs[base..]);
                    self.scratch_pairs.truncate(base);
                    let end = self.pairs.len() as u32;
                    return Some(JsonVal::Obj(start, end));
                }
                _ => return None,
            }
        }
    }
}

pub fn parse_json(src: &str) -> Option<JsonDoc<'_>> {
    if src.len() > LEN_MASK as usize {
        return None;
    }
    let mut p = Parser::new(src);
    let root = p.parse_value()?;
    p.skip_ws();
    if p.pos != p.bytes.len() {
        return None;
    }
    Some(JsonDoc {
        src,
        arena_str: p.arena_str,
        vals: p.vals,
        pairs: p.pairs,
        root,
    })
}

/// Appends a JSON-quoted string (including surrounding `"`) using SIMD string scanning.
pub fn push_json_str(out: &mut String, s: &str) {
    out.push('"');
    let bytes = s.as_bytes();
    let mut last = 0usize;
    while let Some(rel) = simd::find_json_str_special(&bytes[last..]) {
        let i = last + rel;
        if i > last {
            out.push_str(&s[last..i]);
        }
        let b = bytes[i];
        match b {
            b'"' => out.push_str("\\\""),
            b'\\' => out.push_str("\\\\"),
            b'\x08' => out.push_str("\\b"),
            b'\x0c' => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            _ => {
                const HEX: &[u8; 16] = b"0123456789abcdef";
                out.push_str("\\u00");
                out.push(HEX[(b >> 4) as usize] as char);
                out.push(HEX[(b & 0xf) as usize] as char);
            }
        }
        last = i + 1;
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
    out.push('"');
}

/// Exact `10^0..=10^22` table + binary exponentiation for fast float parsing.
#[inline]
fn pow10_f64(mut exp: u32) -> f64 {
    const POW10_EXACT: [f64; 23] = [
        1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15,
        1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
    ];
    if (exp as usize) < POW10_EXACT.len() {
        return POW10_EXACT[exp as usize];
    }
    let mut res = 1.0_f64;
    let mut base = 10.0_f64;
    while exp > 0 {
        if (exp & 1) != 0 {
            res *= base;
        }
        base *= base;
        exp >>= 1;
    }
    res
}

/// 200-byte 2-digit decimal lookup table for ultra-fast `itoa`.
static DEC_DIGITS_LUT: &[u8; 200] = b"\
    0001020304050607080910111213141516171819\
    2021222324252627282930313233343536373839\
    4041424344454647484950515253545556575859\
    6061626364656667686970717273747576777879\
    8081828384858687888990919293949596979899";

/// Appends a decimal `u64` directly to `out` using 2-digit LUT `itoa` without `core::fmt`.
#[cfg_attr(target_arch = "wasm32", inline(never))]
#[cfg_attr(not(target_arch = "wasm32"), inline)]
pub fn push_json_u64(out: &mut String, mut n: u64) {
    if n < 10 {
        out.push((b'0' + n as u8) as char);
        return;
    }
    if n < 100 {
        let d = (n as usize) * 2;
        let pair = [DEC_DIGITS_LUT[d], DEC_DIGITS_LUT[d + 1]];
        // SAFETY: `DEC_DIGITS_LUT` contains only ASCII digits.
        out.push_str(unsafe { core::str::from_utf8_unchecked(&pair) });
        return;
    }
    let mut buf = [0u8; 20];
    let mut i = 20usize;
    while n >= 10_000 {
        let rem = (n % 10_000) as usize;
        n /= 10_000;
        let d1 = (rem / 100) * 2;
        let d2 = (rem % 100) * 2;
        i -= 4;
        buf[i] = DEC_DIGITS_LUT[d1];
        buf[i + 1] = DEC_DIGITS_LUT[d1 + 1];
        buf[i + 2] = DEC_DIGITS_LUT[d2];
        buf[i + 3] = DEC_DIGITS_LUT[d2 + 1];
    }
    if n >= 100 {
        let d = ((n % 100) as usize) * 2;
        n /= 100;
        i -= 2;
        buf[i] = DEC_DIGITS_LUT[d];
        buf[i + 1] = DEC_DIGITS_LUT[d + 1];
    }
    if n >= 10 {
        let d = (n as usize) * 2;
        i -= 2;
        buf[i] = DEC_DIGITS_LUT[d];
        buf[i + 1] = DEC_DIGITS_LUT[d + 1];
    } else {
        i -= 1;
        buf[i] = b'0' + n as u8;
    }
    // SAFETY: `buf[i..]` contains only ASCII digits.
    out.push_str(unsafe { core::str::from_utf8_unchecked(&buf[i..]) });
}

/// Appends a decimal `i64` directly to `out` without `core::fmt`.
#[inline]
pub fn push_json_i64(out: &mut String, n: i64) {
    if n < 0 {
        out.push('-');
        push_json_u64(out, n.unsigned_abs());
    } else {
        push_json_u64(out, n as u64);
    }
}

#[inline]
fn push_frac6(out: &mut String, frac: u64) {
    let f = frac as usize;
    let p0 = (f / 10_000) * 2;
    let rem = f % 10_000;
    let p1 = (rem / 100) * 2;
    let p2 = (rem % 100) * 2;
    let buf = [
        DEC_DIGITS_LUT[p0],
        DEC_DIGITS_LUT[p0 + 1],
        DEC_DIGITS_LUT[p1],
        DEC_DIGITS_LUT[p1 + 1],
        DEC_DIGITS_LUT[p2],
        DEC_DIGITS_LUT[p2 + 1],
    ];
    let mut end = 6usize;
    while end > 1 && buf[end - 1] == b'0' {
        end -= 1;
    }
    out.push('.');
    // SAFETY: `buf[..end]` contains only ASCII digits.
    out.push_str(unsafe { core::str::from_utf8_unchecked(&buf[..end]) });
}

/// Appends a JSON number for `f64` (`null` if non-finite) without pulling `core::fmt::float`.
#[cfg_attr(target_arch = "wasm32", inline(never))]
#[cfg_attr(not(target_arch = "wasm32"), inline)]
pub fn push_json_f64(out: &mut String, v: f64) {
    if !v.is_finite() {
        out.push_str("null");
        return;
    }
    if v == 0.0 {
        out.push('0');
        return;
    }
    if v.fract() == 0.0 && v >= (i64::MIN as f64) && v <= (i64::MAX as f64) {
        push_json_i64(out, v as i64);
        return;
    }
    let neg = v < 0.0;
    let abs = v.abs();
    if abs >= 1e15 {
        if neg {
            out.push('-');
        }
        push_json_u64(out, abs as u64);
        return;
    }
    let scaled = (abs * 1_000_000.0 + 0.5) as u64;
    let whole = scaled / 1_000_000;
    let frac = scaled % 1_000_000;
    if neg && (whole > 0 || frac > 0) {
        out.push('-');
    }
    push_json_u64(out, whole);
    if frac > 0 {
        push_frac6(out, frac);
    }
}

/// Appends a decimal `u64` directly to `out` without `core::fmt`.
#[inline]
pub fn push_u64(out: &mut String, n: u64) {
    push_json_u64(out, n);
}

/// Appends a decimal `i64` directly to `out` without `core::fmt`.
#[inline]
pub fn push_i64(out: &mut String, v: i64) {
    push_json_i64(out, v);
}

/// Appends a decimal `usize` directly to `out` without `core::fmt`.
#[inline]
pub fn push_usize(out: &mut String, n: usize) {
    push_json_u64(out, n as u64);
}

/// Formats finite numbers compactly (non-finite -> `"0"`) without pulling in `core::fmt::float`.
#[cfg_attr(target_arch = "wasm32", inline(never))]
#[cfg_attr(not(target_arch = "wasm32"), inline)]
pub fn push_f64_compact(v: f64, out: &mut String) {
    if !v.is_finite() || v == 0.0 {
        out.push('0');
        return;
    }
    let abs = if v < 0.0 {
        out.push('-');
        -v
    } else {
        v
    };
    if abs < (i64::MAX as f64) {
        let int_part = abs.trunc() as u64;
        let frac = abs - (int_part as f64);
        if frac == 0.0 {
            push_u64(out, int_part);
            return;
        }
        let scaled = ((frac * 1_000_000.0) + 0.5).floor() as u64;
        if scaled == 0 {
            push_u64(out, int_part);
            return;
        }
        if scaled >= 1_000_000 {
            push_u64(out, int_part + 1);
            return;
        }
        push_u64(out, int_part);
        push_frac6(out, scaled);
    } else {
        push_u64(out, abs.trunc() as u64);
    }
}

#[cfg(test)]
mod bench_tests {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    #[test]
    #[ignore]
    fn bench_json_parse_and_emit() {
        let mut children = String::new();
        for i in 0..120 {
            if i > 0 {
                children.push(',');
            }
            children.push_str(&format!(
                r#"{{"type":"paragraph","version":1,"direction":"ltr","format":"","indent":0,"width":1200,"ratio":1.777778,"score":987654321,"children":[{{"type":"extended-text","version":1,"text":"Paragraph {i} with \"quoted\" text & numbers 1234567890 at edge speed.","format":0,"style":"","mode":"normal","detail":0}}]}}"#
            ));
        }
        let doc_json = format!(
            r#"{{"root":{{"children":[{children}],"direction":"ltr","format":"","indent":0,"type":"root","version":1}}}}"#
        );

        fn run(name: &str, bytes_per_iter: usize, iters: u32, mut f: impl FnMut() -> usize) {
            for _ in 0..20 {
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
            eprintln!("[bench:spooky-json] {name:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)");
        }

        run("parse_json + lookup", doc_json.len(), 2_000, || {
            let d = parse_json(black_box(&doc_json)).unwrap();
            let kids = d.root().get("root").unwrap().get("children").unwrap().as_array().unwrap();
            let mut sum = 0usize;
            for c in kids.iter() {
                sum += c.get("width").and_then(|v| v.as_i64()).unwrap_or(0) as usize;
                sum += c.get("type").and_then(|v| v.as_str()).map(|s| s.len()).unwrap_or(0);
            }
            sum
        });

        let parsed = parse_json(&doc_json).unwrap();
        run("to_json_string (emit)", doc_json.len(), 2_000, || {
            let s = black_box(parsed.root()).to_json_string();
            s.len()
        });

        run("push_u64 x 1000", 8000, 10_000, || {
            let mut s = String::with_capacity(12_000);
            for i in 0..1000u64 {
                push_u64(&mut s, black_box(i * 123_456_789 + 42));
            }
            s.len()
        });
    }
}
