//! Pure-Rust Zstandard (RFC 8878) BLOB codec with an embedded 16 KiB standardized,
//! domain-agnostic Ghost Schema dictionary (`ghost_zstd.dict`).
//!
//! Wire format (self-describing 1-byte codec tag + payload):
//! - `0x00` + raw bytes (used for tiny payloads < 64 B or incompressible input so size never grows)
//! - `0x02` + magicless Zstd frame compressed at level 6 without a dictionary
//! - `0x03` + magicless Zstd frame compressed at level 6 using standardized `ghost_zstd.dict` (schema v2)

use std::cell::RefCell;
use zstd_rs::{
    CompressionConfig, Compressor, DecoderDictionary, Decompressor, Dictionary, DictionaryFormat,
    EncoderDictionary, FrameFormat,
};

const TAG_RAW: u8 = 0x00;
const TAG_ZSTD_RAW: u8 = 0x02;
const TAG_ZSTD_SCHEMA_V2: u8 = 0x03;

const MIN_COMPRESS_BYTES: usize = 64;
const MAX_DECOMPRESS_BYTES: usize = 16 * 1024 * 1024;
const DEFAULT_ZSTD_LEVEL: i32 = 6;

static GHOST_SCHEMA_DICT_BYTES: &[u8] = include_bytes!("ghost_zstd.dict");

struct ZstdEncState {
    enc: Compressor,
    dict_enc: EncoderDictionary,
}

struct ZstdDecState {
    dict_dec: DecoderDictionary,
    dec: Decompressor,
}

thread_local! {
    static ZSTD_ENC: RefCell<Option<ZstdEncState>> = const { RefCell::new(None) };
    static ZSTD_DEC: RefCell<Option<ZstdDecState>> = const { RefCell::new(None) };
}

fn with_enc<R>(f: impl FnOnce(&mut ZstdEncState) -> R) -> R {
    ZSTD_ENC.with(|cell| {
        let mut slot = cell.borrow_mut();
        let st = slot.get_or_insert_with(|| {
            let dict = Dictionary::new(GHOST_SCHEMA_DICT_BYTES, DictionaryFormat::Detect)
                .expect("embedded ghost_zstd.dict must be valid");
            let dict_enc = EncoderDictionary::new(&dict, DEFAULT_ZSTD_LEVEL)
                .expect("EncoderDictionary build failed");
            let cfg = CompressionConfig {
                level: DEFAULT_ZSTD_LEVEL,
                checksum: false,
                content_size: true,
                dict_id: false,
                format: FrameFormat::Magicless,
                ..CompressionConfig::DEFAULT
            };
            let enc = Compressor::new(cfg).expect("Compressor init failed");
            ZstdEncState { enc, dict_enc }
        });
        f(st)
    })
}

fn with_dec<R>(f: impl FnOnce(&mut ZstdDecState) -> R) -> R {
    ZSTD_DEC.with(|cell| {
        let mut slot = cell.borrow_mut();
        let st = slot.get_or_insert_with(|| {
            let dict = Dictionary::new(GHOST_SCHEMA_DICT_BYTES, DictionaryFormat::Detect)
                .expect("embedded ghost_zstd.dict must be valid");
            let dict_dec =
                DecoderDictionary::new(dict).expect("DecoderDictionary build failed");
            ZstdDecState {
                dict_dec,
                dec: Decompressor::new(),
            }
        });
        f(st)
    })
}

/// Reads the exact `Frame_Content_Size` from a magicless RFC 8878 Zstd frame header, if present.
#[inline]
fn magicless_frame_content_size(payload: &[u8]) -> Option<usize> {
    let fhd = *payload.first()?;
    let fcs_flag = fhd >> 6;
    let single_segment = (fhd & 0x20) != 0;
    let did_size = match fhd & 0x03 {
        0 => 0usize,
        1 => 1,
        2 => 2,
        _ => 4,
    };
    let mut off = 1usize;
    if !single_segment {
        off += 1; // Window_Descriptor
    }
    off += did_size;

    let size = match fcs_flag {
        0 => {
            if single_segment {
                *payload.get(off)? as usize
            } else {
                return None;
            }
        }
        1 => {
            let b = payload.get(off..off + 2)?;
            u16::from_le_bytes([b[0], b[1]]) as usize + 256
        }
        2 => {
            let b = payload.get(off..off + 4)?;
            u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize
        }
        _ => {
            let b = payload.get(off..off + 8)?;
            let v = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
            usize::try_from(v).ok()?
        }
    };
    Some(size)
}

#[inline]
fn initial_decode_cap(payload: &[u8]) -> usize {
    if let Some(exact) = magicless_frame_content_size(payload) {
        exact.min(MAX_DECOMPRESS_BYTES)
    } else {
        payload.len().saturating_mul(3).min(MAX_DECOMPRESS_BYTES)
    }
}

/// Encodes arbitrary bytes into a compact versioned Zstd BLOB using the standardized Ghost schema dictionary.
/// Never expands tiny or incompressible inputs (falls back to `TAG_RAW`).
pub fn encode_blob(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.len() < MIN_COMPRESS_BYTES {
        let mut out = Vec::with_capacity(1 + input.len());
        out.push(TAG_RAW);
        out.extend_from_slice(input);
        return Ok(out);
    }

    with_enc(|st| {
        let mut compressed = Vec::with_capacity(1 + input.len() / 2);
        compressed.push(TAG_ZSTD_SCHEMA_V2);
        st.enc
            .compress(input, Some(&st.dict_enc), &mut compressed)
            .map_err(|e| format!("zstd encode failed: {e:?}"))?;

        if compressed.len() < 1 + input.len() {
            Ok(compressed)
        } else {
            let mut raw = Vec::with_capacity(1 + input.len());
            raw.push(TAG_RAW);
            raw.extend_from_slice(input);
            Ok(raw)
        }
    })
}

/// Decodes a versioned Zstd BLOB back into its original bytes.
pub fn decode_blob(input: &[u8]) -> Result<Vec<u8>, String> {
    if input.is_empty() {
        return Err("empty compressed blob".to_string());
    }
    let tag = input[0];
    let payload = &input[1..];

    match tag {
        TAG_RAW => Ok(payload.to_vec()),
        TAG_ZSTD_SCHEMA_V2 => with_dec(|st| {
            let mut out = Vec::with_capacity(initial_decode_cap(payload));
            st.dec
                .decompress_format(
                    FrameFormat::Magicless,
                    payload,
                    Some(&st.dict_dec),
                    MAX_DECOMPRESS_BYTES,
                    &mut out,
                )
                .map_err(|e| format!("zstd schema-v2 decode failed: {e:?}"))?;
            Ok(out)
        }),
        TAG_ZSTD_RAW => with_dec(|st| {
            let mut out = Vec::with_capacity(initial_decode_cap(payload));
            st.dec
                .decompress_format(
                    FrameFormat::Magicless,
                    payload,
                    None,
                    MAX_DECOMPRESS_BYTES,
                    &mut out,
                )
                .map_err(|e| format!("zstd raw decode failed: {e:?}"))?;
            Ok(out)
        }),
        other => Err(format!("unknown compressed blob tag: 0x{other:02x}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_exact_frame_content_size() {
        for &n in &[10usize, 100, 300, 16_384, 70_000] {
            let input = "Ghost Lexical JSON payload with repeated keys. ".repeat((n / 47) + 1);
            let slice = &input.as_bytes()[..n];
            let encoded = encode_blob(slice).unwrap();
            if encoded[0] == TAG_ZSTD_SCHEMA_V2 {
                assert_eq!(magicless_frame_content_size(&encoded[1..]), Some(slice.len()));
            }
            let decoded = decode_blob(&encoded).unwrap();
            assert_eq!(decoded, slice);
        }
    }
}
