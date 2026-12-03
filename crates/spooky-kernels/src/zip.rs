//! Pure, stateless bounded ZIP parser and streaming DEFLATE decompressor.
//!
//! Security & resource invariants:
//! - Parses EOCD (with comment / ZIP64 locator) and Central Directory FIRST before decompressing.
//! - Rejects encrypted archives, multi-disk archives, path traversal, control chars, prototype-pollution keys,
//!   and unsupported compression methods prior to allocating entry payloads.
//! - Bounds DEFLATE inflation strictly by `min(max_file_bytes, max_total_bytes - actual_total)` so
//!   header-lying zip bombs abort immediately without exceeding limits or OOMing the isolate.
//! - Verifies CRC-32 IEEE and exact uncompressed length on every entry.
//! - Packs all entries into a single contiguous binary frame for zero-copy JS subarray extraction:
//!   `[entryCount: u32 LE] + repeat([nameLen: u32 LE][nameUtf8][dataLen: u32 LE][dataBytes])`.

use std::borrow::Cow;
use std::sync::OnceLock;

use miniz_oxide::inflate::core::{
    decompress, inflate_flags::TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF, DecompressorOxide,
};
use miniz_oxide::inflate::TINFLStatus;

const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const ZIP64_LOCATOR_SIG: [u8; 4] = [0x50, 0x4b, 0x06, 0x07];
const ZIP64_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x06, 0x06];
const CDFH_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const LFH_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];

const FLAG_ENCRYPTED: u16 = 0x0001;
const FLAG_UTF8: u16 = 0x0800;

const METHOD_STORED: u16 = 0;
const METHOD_DEFLATE: u16 = 8;

const MAX_ZIP_COMMENT: usize = 65_535;
const INITIAL_RESERVE_FACTOR: usize = 16;
const MIN_SAFE_RESERVE_BYTES: usize = 64 * 1024;

#[inline]
fn read_u16(b: &[u8], off: usize) -> Option<u16> {
    let slice = b.get(off..off.checked_add(2)?)?;
    Some(u16::from_le_bytes([slice[0], slice[1]]))
}

#[inline]
fn read_u32(b: &[u8], off: usize) -> Option<u32> {
    let slice = b.get(off..off.checked_add(4)?)?;
    Some(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

#[inline]
fn read_u64(b: &[u8], off: usize) -> Option<u64> {
    let slice = b.get(off..off.checked_add(8)?)?;
    Some(u64::from_le_bytes([
        slice[0], slice[1], slice[2], slice[3], slice[4], slice[5], slice[6], slice[7],
    ]))
}

fn crc32_tables() -> &'static [[u32; 256]; 8] {
    static TABLES: OnceLock<[[u32; 256]; 8]> = OnceLock::new();
    TABLES.get_or_init(|| {
        let mut tables = [[0u32; 256]; 8];
        for i in 0..256 {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if (c & 1) != 0 {
                    (c >> 1) ^ 0xEDB8_8320
                } else {
                    c >> 1
                };
            }
            tables[0][i] = c;
        }
        for t in 1..8 {
            for i in 0..256 {
                let prev = tables[t - 1][i];
                tables[t][i] = (prev >> 8) ^ tables[0][(prev & 0xff) as usize];
            }
        }
        tables
    })
}

/// Computes IEEE 802.3 CRC-32 using hardware CRC32 instructions on ARMv8 when available,
/// or slicing-by-8 with lazy table initialization (zero .rodata bloat).
pub fn crc32_ieee(data: &[u8]) -> u32 {
    crc32_ieee_update(0, data)
}

/// Streaming IEEE 802.3 CRC-32 update (`previous_crc` starts at `0`).
pub fn crc32_ieee_update(previous_crc: u32, data: &[u8]) -> u32 {
    #[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
    {
        // SAFETY: guarded by `target_feature = "crc"`.
        return unsafe { crc32_ieee_aarch64_update(previous_crc, data) };
    }
    #[allow(unreachable_code)]
    crc32_ieee_slicing8_update(previous_crc, data)
}

#[cfg(all(target_arch = "aarch64", target_feature = "crc"))]
#[target_feature(enable = "crc")]
unsafe fn crc32_ieee_aarch64_update(previous_crc: u32, data: &[u8]) -> u32 {
    use core::arch::aarch64::{__crc32b, __crc32d, __crc32h, __crc32w};
    let mut crc = !previous_crc;
    let mut chunks = data.chunks_exact(8);
    for c in &mut chunks {
        let v = u64::from_le_bytes([c[0], c[1], c[2], c[3], c[4], c[5], c[6], c[7]]);
        crc = __crc32d(crc, v);
    }
    let mut rem = chunks.remainder();
    if rem.len() >= 4 {
        crc = __crc32w(crc, u32::from_le_bytes([rem[0], rem[1], rem[2], rem[3]]));
        rem = &rem[4..];
    }
    if rem.len() >= 2 {
        crc = __crc32h(crc, u16::from_le_bytes([rem[0], rem[1]]));
        rem = &rem[2..];
    }
    if let Some(&b) = rem.first() {
        crc = __crc32b(crc, b);
    }
    !crc
}

fn crc32_ieee_slicing8_update(previous_crc: u32, data: &[u8]) -> u32 {
    let tables = crc32_tables();
    let mut crc = !previous_crc;
    let mut chunks = data.chunks_exact(8);
    for chunk in &mut chunks {
        let v0 = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
        let v1 = u32::from_le_bytes([chunk[4], chunk[5], chunk[6], chunk[7]]);
        let c0 = crc ^ v0;
        crc = tables[7][(c0 & 0xff) as usize]
            ^ tables[6][((c0 >> 8) & 0xff) as usize]
            ^ tables[5][((c0 >> 16) & 0xff) as usize]
            ^ tables[4][((c0 >> 24) & 0xff) as usize]
            ^ tables[3][(v1 & 0xff) as usize]
            ^ tables[2][((v1 >> 8) & 0xff) as usize]
            ^ tables[1][((v1 >> 16) & 0xff) as usize]
            ^ tables[0][((v1 >> 24) & 0xff) as usize];
    }
    for &b in chunks.remainder() {
        crc = (crc >> 8) ^ tables[0][((crc as u8) ^ b) as usize];
    }
    !crc
}

/// Reusable scratch buffer for zero-malloc streaming CRC-32 updates across the WASM boundary.
pub struct Crc32ScratchBuffer {
    buf: Vec<u8>,
}

impl Crc32ScratchBuffer {
    pub fn new(cap: usize) -> Self {
        let size = cap.max(4096);
        Self { buf: vec![0u8; size] }
    }

    pub fn ptr(&mut self) -> *mut u8 {
        self.buf.as_mut_ptr()
    }

    pub fn cap(&self) -> usize {
        self.buf.len()
    }

    pub fn update(&self, previous_crc: u32, len: usize) -> u32 {
        let n = len.min(self.buf.len());
        crc32_ieee_update(previous_crc, &self.buf[..n])
    }
}

/// Matches `isSafeArchivePath` in `src/lib/http-utils.ts` character-for-character.
pub fn is_safe_archive_path(raw: &str) -> bool {
    if raw.is_empty() || raw.starts_with('/') {
        return false;
    }
    for &b in raw.as_bytes() {
        if b == b'\\' || b < 0x20 || b == 0x7f {
            return false;
        }
    }
    let trimmed = raw.strip_suffix('/').unwrap_or(raw);
    if trimmed.is_empty() {
        return false;
    }
    for seg in trimmed.split('/') {
        if matches!(
            seg,
            "" | "." | ".." | "__proto__" | "constructor" | "prototype"
        ) {
            return false;
        }
    }
    true
}

fn decode_entry_name<'a>(raw: &'a [u8], utf8_flag: bool) -> Result<Cow<'a, str>, String> {
    if utf8_flag {
        std::str::from_utf8(raw)
            .map(Cow::Borrowed)
            .map_err(|_| "Invalid UTF-8 filename in ZIP archive".to_owned())
    } else if let Ok(s) = std::str::from_utf8(raw) {
        Ok(Cow::Borrowed(s))
    } else {
        // Legacy non-UTF8 ZIP entries: decode raw bytes as ISO-8859-1 / Latin-1 (matching fflate).
        let mut s = String::with_capacity(raw.len() * 2);
        for &b in raw {
            s.push(b as char);
        }
        Ok(Cow::Owned(s))
    }
}

#[inline]
fn limit_exceeded_err(
    name: &str,
    max_file_bytes: usize,
    max_total_bytes: usize,
    remaining_total: usize,
) -> String {
    if max_file_bytes <= remaining_total {
        format!("Archive entry \"{name}\" exceeds maximum file size ({max_file_bytes} bytes)")
    } else {
        format!("Archive exceeds maximum uncompressed size ({max_total_bytes} bytes)")
    }
}

struct EocdInfo {
    total_entries: u64,
    cd_offset: usize,
    cd_size: usize,
    cd_limit: usize,
}

fn find_eocd(bytes: &[u8]) -> Result<EocdInfo, String> {
    if bytes.len() < 22 {
        return Err("Invalid ZIP archive: file too small".to_owned());
    }
    let max_start = bytes.len() - 22;
    let min_start = max_start.saturating_sub(MAX_ZIP_COMMENT);

    let mut eocd_pos = None;
    for pos in (min_start..=max_start).rev() {
        if bytes.get(pos..pos + 4) == Some(&EOCD_SIG) {
            let comment_len = read_u16(bytes, pos + 20).unwrap_or(u16::MAX) as usize;
            if pos + 22 + comment_len == bytes.len() {
                eocd_pos = Some(pos);
                break;
            }
        }
    }

    let pos = eocd_pos.ok_or_else(|| "Invalid ZIP archive: end of central directory not found".to_owned())?;
    let disk_num = read_u16(bytes, pos + 4).ok_or("Invalid ZIP EOCD")?;
    let cd_disk = read_u16(bytes, pos + 6).ok_or("Invalid ZIP EOCD")?;
    let entries_disk = read_u16(bytes, pos + 8).ok_or("Invalid ZIP EOCD")?;
    let total_entries16 = read_u16(bytes, pos + 10).ok_or("Invalid ZIP EOCD")?;
    let cd_size32 = read_u32(bytes, pos + 12).ok_or("Invalid ZIP EOCD")?;
    let cd_offset32 = read_u32(bytes, pos + 16).ok_or("Invalid ZIP EOCD")?;

    // Check for ZIP64 EOCD Locator immediately preceding EOCD.
    if pos >= 20 && bytes.get(pos - 20..pos - 16) == Some(&ZIP64_LOCATOR_SIG) {
        let loc_pos = pos - 20;
        let loc_disk = read_u32(bytes, loc_pos + 4).ok_or("Invalid ZIP64 locator")?;
        let z64_off_u64 = read_u64(bytes, loc_pos + 8).ok_or("Invalid ZIP64 locator")?;
        let total_disks = read_u32(bytes, loc_pos + 16).ok_or("Invalid ZIP64 locator")?;
        if loc_disk != 0 || total_disks > 1 {
            return Err("Multi-disk ZIP64 archives are not supported".to_owned());
        }
        let z64_off = usize::try_from(z64_off_u64).map_err(|_| "ZIP64 offset out of range")?;
        if z64_off.checked_add(56).is_none_or(|end| end > loc_pos)
            || bytes.get(z64_off..z64_off + 4) != Some(&ZIP64_EOCD_SIG)
        {
            return Err("Invalid ZIP64 end of central directory".to_owned());
        }
        let z_disk = read_u32(bytes, z64_off + 16).ok_or("Invalid ZIP64 EOCD")?;
        let z_cd_disk = read_u32(bytes, z64_off + 20).ok_or("Invalid ZIP64 EOCD")?;
        let z_entries_disk = read_u64(bytes, z64_off + 24).ok_or("Invalid ZIP64 EOCD")?;
        let z_total_entries = read_u64(bytes, z64_off + 32).ok_or("Invalid ZIP64 EOCD")?;
        let z_cd_size = read_u64(bytes, z64_off + 40).ok_or("Invalid ZIP64 EOCD")?;
        let z_cd_offset = read_u64(bytes, z64_off + 48).ok_or("Invalid ZIP64 EOCD")?;
        if z_disk != 0 || z_cd_disk != 0 || z_entries_disk != z_total_entries {
            return Err("Multi-disk ZIP64 archives are not supported".to_owned());
        }
        let cd_offset = usize::try_from(z_cd_offset).map_err(|_| "ZIP64 central directory offset out of range")?;
        let cd_size = usize::try_from(z_cd_size).map_err(|_| "ZIP64 central directory size out of range")?;
        if cd_offset.checked_add(cd_size).is_none_or(|end| end > z64_off) {
            return Err("Invalid ZIP64 central directory bounds".to_owned());
        }
        return Ok(EocdInfo {
            total_entries: z_total_entries,
            cd_offset,
            cd_size,
            cd_limit: cd_offset + cd_size,
        });
    }

    if disk_num != 0 || cd_disk != 0 || entries_disk != total_entries16 {
        return Err("Multi-disk ZIP archives are not supported".to_owned());
    }
    if total_entries16 == u16::MAX || cd_size32 == u32::MAX || cd_offset32 == u32::MAX {
        return Err("Invalid ZIP64 archive: missing ZIP64 end of central directory".to_owned());
    }

    let cd_offset = cd_offset32 as usize;
    let cd_size = cd_size32 as usize;
    if cd_offset.checked_add(cd_size).is_none_or(|end| end > pos) {
        return Err("Invalid ZIP central directory bounds".to_owned());
    }

    Ok(EocdInfo {
        total_entries: total_entries16 as u64,
        cd_offset,
        cd_size,
        cd_limit: cd_offset + cd_size,
    })
}

fn parse_zip64_extra(
    extra: &[u8],
    need_uncomp: bool,
    need_comp: bool,
    need_off: bool,
) -> Option<(Option<u64>, Option<u64>, Option<u64>)> {
    let mut pos = 0usize;
    while pos + 4 <= extra.len() {
        let tag = read_u16(extra, pos)?;
        let len = read_u16(extra, pos + 2)? as usize;
        let data_start = pos + 4;
        let data_end = data_start.checked_add(len)?;
        if data_end > extra.len() {
            return None;
        }
        if tag == 0x0001 {
            let chunk = &extra[data_start..data_end];
            let mut off = 0usize;
            let uncomp = if need_uncomp {
                let v = read_u64(chunk, off)?;
                off += 8;
                Some(v)
            } else {
                None
            };
            let comp = if need_comp {
                let v = read_u64(chunk, off)?;
                off += 8;
                Some(v)
            } else {
                None
            };
            let lfh_off = if need_off {
                let v = read_u64(chunk, off)?;
                Some(v)
            } else {
                None
            };
            return Some((uncomp, comp, lfh_off));
        }
        pos = data_end;
    }
    None
}

struct ZipEntryMeta<'a> {
    name: Cow<'a, str>,
    method: u16,
    crc32: u32,
    data_start: usize,
    data_end: usize,
    declared_uncompressed: usize,
}

fn parse_central_directory<'a>(
    bytes: &'a [u8],
    eocd: &EocdInfo,
    max_entries: usize,
    max_file_bytes: usize,
    max_total_bytes: usize,
) -> Result<(Vec<ZipEntryMeta<'a>>, usize, usize), String> {
    let expected = usize::try_from(eocd.total_entries)
        .map_err(|_| format!("Archive exceeds maximum entry count ({max_entries})"))?;
    let mut entries = Vec::with_capacity(expected);
    let mut total_declared: usize = 0;
    let mut total_name_bytes: usize = 0;
    let mut cursor = eocd.cd_offset;

    while cursor < eocd.cd_limit {
        let next_count = entries.len() + 1;
        if next_count > max_entries {
            return Err(format!("Archive exceeds maximum entry count ({max_entries})"));
        }
        if cursor.checked_add(46).is_none_or(|end| end > eocd.cd_limit)
            || bytes.get(cursor..cursor + 4) != Some(&CDFH_SIG)
        {
            return Err("Invalid or truncated ZIP central directory entry".to_owned());
        }

        let flags = read_u16(bytes, cursor + 8).ok_or("Invalid ZIP CDFH")?;
        let method = read_u16(bytes, cursor + 10).ok_or("Invalid ZIP CDFH")?;
        let crc32 = read_u32(bytes, cursor + 16).ok_or("Invalid ZIP CDFH")?;
        let comp32 = read_u32(bytes, cursor + 20).ok_or("Invalid ZIP CDFH")?;
        let uncomp32 = read_u32(bytes, cursor + 24).ok_or("Invalid ZIP CDFH")?;
        let name_len = read_u16(bytes, cursor + 28).ok_or("Invalid ZIP CDFH")? as usize;
        let extra_len = read_u16(bytes, cursor + 30).ok_or("Invalid ZIP CDFH")? as usize;
        let comment_len = read_u16(bytes, cursor + 32).ok_or("Invalid ZIP CDFH")? as usize;
        let lfh_off32 = read_u32(bytes, cursor + 42).ok_or("Invalid ZIP CDFH")?;

        let name_start = cursor + 46;
        let extra_start = name_start.checked_add(name_len).ok_or("Invalid ZIP CDFH bounds")?;
        let comment_start = extra_start.checked_add(extra_len).ok_or("Invalid ZIP CDFH bounds")?;
        let next_cursor = comment_start.checked_add(comment_len).ok_or("Invalid ZIP CDFH bounds")?;
        if next_cursor > eocd.cd_limit {
            return Err("Invalid or truncated ZIP central directory entry".to_owned());
        }

        let name = decode_entry_name(&bytes[name_start..extra_start], (flags & FLAG_UTF8) != 0)?;
        if !is_safe_archive_path(&name) {
            return Err(format!("Invalid archive entry path: {name}"));
        }
        if (flags & FLAG_ENCRYPTED) != 0 {
            return Err(format!("Encrypted ZIP entry \"{name}\" is not supported"));
        }
        if method != METHOD_STORED && method != METHOD_DEFLATE {
            return Err(format!("Unsupported ZIP compression method ({method}) for entry \"{name}\""));
        }

        let need_uncomp = uncomp32 == u32::MAX;
        let need_comp = comp32 == u32::MAX;
        let need_off = lfh_off32 == u32::MAX;

        let (uncomp64, comp64, lfh_off64) = if need_uncomp || need_comp || need_off {
            let (u, c, o) = parse_zip64_extra(
                &bytes[extra_start..comment_start],
                need_uncomp,
                need_comp,
                need_off,
            )
            .ok_or("Missing ZIP64 extra field")?;
            (
                u.unwrap_or(uncomp32 as u64),
                c.unwrap_or(comp32 as u64),
                o.unwrap_or(lfh_off32 as u64),
            )
        } else {
            (uncomp32 as u64, comp32 as u64, lfh_off32 as u64)
        };

        if uncomp64 > max_file_bytes as u64 {
            return Err(format!(
                "Archive entry \"{name}\" exceeds maximum file size ({max_file_bytes} bytes)"
            ));
        }
        let declared_uncompressed = uncomp64 as usize;
        let new_total = total_declared
            .checked_add(declared_uncompressed)
            .ok_or_else(|| format!("Archive exceeds maximum uncompressed size ({max_total_bytes} bytes)"))?;
        if new_total > max_total_bytes {
            return Err(format!(
                "Archive exceeds maximum uncompressed size ({max_total_bytes} bytes)"
            ));
        }
        total_declared = new_total;

        let compressed_size =
            usize::try_from(comp64).map_err(|_| format!("Archive entry \"{name}\" compressed size out of range"))?;
        if method == METHOD_STORED && compressed_size != declared_uncompressed {
            return Err(format!("Corrupt stored ZIP entry \"{name}\": size mismatch"));
        }

        let lfh_off =
            usize::try_from(lfh_off64).map_err(|_| format!("Archive entry \"{name}\" header offset out of range"))?;
        if lfh_off.checked_add(30).is_none_or(|end| end > eocd.cd_offset)
            || bytes.get(lfh_off..lfh_off + 4) != Some(&LFH_SIG)
        {
            return Err(format!("Invalid local file header for archive entry \"{name}\""));
        }

        let lfh_flags = read_u16(bytes, lfh_off + 6).ok_or("Invalid ZIP LFH")?;
        let lfh_method = read_u16(bytes, lfh_off + 8).ok_or("Invalid ZIP LFH")?;
        if (lfh_flags & FLAG_ENCRYPTED) != 0 {
            return Err(format!("Encrypted ZIP entry \"{name}\" is not supported"));
        }
        if lfh_method != method {
            return Err(format!("Inconsistent compression method for archive entry \"{name}\""));
        }

        let lfh_name_len = read_u16(bytes, lfh_off + 26).ok_or("Invalid ZIP LFH")? as usize;
        let lfh_extra_len = read_u16(bytes, lfh_off + 28).ok_or("Invalid ZIP LFH")? as usize;
        let data_start = lfh_off
            .checked_add(30)
            .and_then(|v| v.checked_add(lfh_name_len))
            .and_then(|v| v.checked_add(lfh_extra_len))
            .ok_or("Invalid ZIP LFH bounds")?;
        let data_end = data_start
            .checked_add(compressed_size)
            .ok_or("Invalid ZIP compressed payload bounds")?;
        if data_end > eocd.cd_offset {
            return Err(format!("Truncated payload for archive entry \"{name}\""));
        }

        total_name_bytes += name.len();
        entries.push(ZipEntryMeta {
            name,
            method,
            crc32,
            data_start,
            data_end,
            declared_uncompressed,
        });
        cursor = next_cursor;
    }

    if entries.len() != expected {
        return Err("ZIP central directory entry count mismatch".to_owned());
    }

    Ok((entries, total_declared, total_name_bytes))
}

fn inflate_bounded_into(
    decomp: &mut DecompressorOxide,
    src: &[u8],
    out: &mut Vec<u8>,
    data_start_out: usize,
    declared_uncompressed: usize,
    allowed_max: usize,
    name: &str,
    max_file_bytes: usize,
    max_total_bytes: usize,
    remaining_total: usize,
) -> Result<usize, String> {
    let max_guess = src.len().saturating_mul(INITIAL_RESERVE_FACTOR).max(4096);
    let initial_out = declared_uncompressed.min(max_guess).min(allowed_max);

    decomp.init();
    let mut in_pos = 0usize;
    let mut written = 0usize;
    let mut cur_cap = initial_out;
    out.resize(data_start_out + cur_cap, 0);

    loop {
        let (status, in_consumed, out_written) = decompress(
            decomp,
            &src[in_pos..],
            &mut out[data_start_out..],
            written,
            TINFL_FLAG_USING_NON_WRAPPING_OUTPUT_BUF,
        );
        in_pos += in_consumed;
        written += out_written;

        match status {
            TINFLStatus::Done => {
                out.truncate(data_start_out + written);
                return Ok(written);
            }
            TINFLStatus::HasMoreOutput => {
                if written >= allowed_max {
                    return Err(limit_exceeded_err(
                        name,
                        max_file_bytes,
                        max_total_bytes,
                        remaining_total,
                    ));
                }
                let next_cap = if cur_cap == 0 {
                    64.min(allowed_max)
                } else {
                    cur_cap.saturating_mul(2).min(allowed_max)
                };
                if next_cap <= cur_cap {
                    return Err(limit_exceeded_err(
                        name,
                        max_file_bytes,
                        max_total_bytes,
                        remaining_total,
                    ));
                }
                cur_cap = next_cap;
                out.resize(data_start_out + cur_cap, 0);
            }
            TINFLStatus::FailedCannotMakeProgress | TINFLStatus::NeedsMoreInput => {
                return Err(format!(
                    "Corrupt or truncated deflate stream for archive entry \"{name}\""
                ));
            }
            _ => {
                return Err(format!("Failed to decompress archive entry \"{name}\""));
            }
        }
    }
}

/// Safely parses and decompresses a ZIP archive into a single packed binary frame:
/// `[entryCount: u32 LE] + repeat([nameLen: u32 LE][nameUtf8][dataLen: u32 LE][dataBytes])`.
pub fn safe_unzip(
    bytes: &[u8],
    max_entries: u32,
    max_file_bytes: u32,
    max_total_bytes: u32,
) -> Result<Vec<u8>, String> {
    let max_entries_us = max_entries as usize;
    let max_file_us = max_file_bytes as usize;
    let max_total_us = max_total_bytes as usize;

    let eocd = find_eocd(bytes)?;
    if eocd.total_entries > max_entries as u64 {
        return Err(format!("Archive exceeds maximum entry count ({max_entries})"));
    }

    if eocd.total_entries == 0 {
        if eocd.cd_size != 0 {
            return Err("Invalid ZIP archive: non-empty central directory with 0 entries".to_owned());
        }
        return Ok(vec![0u8; 4]);
    }

    let (entries, total_declared, total_name_bytes) =
        parse_central_directory(bytes, &eocd, max_entries_us, max_file_us, max_total_us)?;

    let safe_payload_reserve = total_declared.min(
        bytes
            .len()
            .saturating_mul(INITIAL_RESERVE_FACTOR)
            .max(MIN_SAFE_RESERVE_BYTES),
    );
    let initial_cap = 4usize
        .saturating_add(entries.len().saturating_mul(8))
        .saturating_add(total_name_bytes)
        .saturating_add(safe_payload_reserve);

    let mut packed = Vec::with_capacity(initial_cap);
    packed.extend_from_slice(&(entries.len() as u32).to_le_bytes());

    let mut actual_total: usize = 0;
    // Hoist a single DecompressorOxide across all entries and reset via `.init()`, avoiding
    // repeated Huffman table initializations on every deflated archive entry.
    let mut decomp = DecompressorOxide::new();

    for entry in &entries {
        let name_bytes = entry.name.as_bytes();
        packed.extend_from_slice(&(name_bytes.len() as u32).to_le_bytes());
        packed.extend_from_slice(name_bytes);

        let len_pos = packed.len();
        packed.extend_from_slice(&[0u8; 4]);
        let data_start_out = packed.len();

        let remaining_total = max_total_us - actual_total;
        let allowed_max = max_file_us.min(remaining_total);
        let src = &bytes[entry.data_start..entry.data_end];

        let written = if entry.method == METHOD_STORED {
            if src.len() > allowed_max {
                return Err(limit_exceeded_err(
                    &entry.name,
                    max_file_us,
                    max_total_us,
                    remaining_total,
                ));
            }
            packed.extend_from_slice(src);
            src.len()
        } else {
            inflate_bounded_into(
                &mut decomp,
                src,
                &mut packed,
                data_start_out,
                entry.declared_uncompressed,
                allowed_max,
                &entry.name,
                max_file_us,
                max_total_us,
                remaining_total,
            )?
        };

        if written != entry.declared_uncompressed {
            return Err(format!(
                "Archive entry \"{}\" uncompressed size mismatch (expected {}, got {})",
                entry.name, entry.declared_uncompressed, written
            ));
        }

        let actual_crc = crc32_ieee(&packed[data_start_out..data_start_out + written]);
        if actual_crc != entry.crc32 {
            return Err(format!(
                "CRC-32 mismatch for archive entry \"{}\"",
                entry.name
            ));
        }

        packed[len_pos..len_pos + 4].copy_from_slice(&(written as u32).to_le_bytes());
        actual_total += written;
    }

    Ok(packed)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crc32_bitwise(data: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in data {
            crc ^= b as u32;
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    #[test]
    fn crc32_matches_known_vectors_and_bitwise_reference() {
        assert_eq!(crc32_ieee(b""), 0x0000_0000);
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(
            crc32_ieee(b"The quick brown fox jumps over the lazy dog"),
            0x414F_A339
        );

        let mut buf = vec![0u8; 128];
        let mut x = 0x1234_5678u32;
        for b in &mut buf {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            *b = (x >> 24) as u8;
        }
        for start in 0..8 {
            for len in 0..65 {
                let slice = &buf[start..start + len];
                assert_eq!(crc32_ieee(slice), crc32_bitwise(slice));
            }
        }
    }

    #[test]
    fn path_validation_matches_http_utils() {
        assert!(is_safe_archive_path("theme/index.hbs"));
        assert!(is_safe_archive_path("theme/"));
        assert!(!is_safe_archive_path(""));
        assert!(!is_safe_archive_path("/"));
        assert!(!is_safe_archive_path("/abs/path"));
        assert!(!is_safe_archive_path("../evil.txt"));
        assert!(!is_safe_archive_path("a/../../b"));
        assert!(!is_safe_archive_path("a//b"));
        assert!(!is_safe_archive_path("a//"));
        assert!(!is_safe_archive_path("__proto__/x"));
        assert!(!is_safe_archive_path("a/constructor/b"));
        assert!(!is_safe_archive_path("prototype"));
        assert!(!is_safe_archive_path("a\\b"));
        assert!(!is_safe_archive_path("a\0b"));
        assert!(!is_safe_archive_path("a\nb"));
        assert!(!is_safe_archive_path("a\x7fb"));
    }

    fn build_stored_zip(entries: &[(&str, &[u8])], comment: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, data) in entries {
            let lfh_off = out.len() as u32;
            let crc = crc32_ieee(data);
            let name_bytes = name.as_bytes();

            // LFH
            out.extend_from_slice(&LFH_SIG);
            out.extend_from_slice(&20u16.to_le_bytes());
            out.extend_from_slice(&FLAG_UTF8.to_le_bytes());
            out.extend_from_slice(&METHOD_STORED.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            // CDFH
            cd.extend_from_slice(&CDFH_SIG);
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&20u16.to_le_bytes());
            cd.extend_from_slice(&FLAG_UTF8.to_le_bytes());
            cd.extend_from_slice(&METHOD_STORED.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u32.to_le_bytes());
            cd.extend_from_slice(&lfh_off.to_le_bytes());
            cd.extend_from_slice(name_bytes);
        }

        let cd_off = out.len() as u32;
        let cd_len = cd.len() as u32;
        out.extend_from_slice(&cd);

        // EOCD
        out.extend_from_slice(&EOCD_SIG);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&cd_len.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());
        out.extend_from_slice(&(comment.len() as u16).to_le_bytes());
        out.extend_from_slice(comment);
        out
    }

    #[test]
    fn handles_empty_and_commented_stored_archives() {
        let empty = build_stored_zip(&[], b"hello comment");
        let packed = safe_unzip(&empty, 500, 1024, 1024).unwrap();
        assert_eq!(packed, vec![0, 0, 0, 0]);

        let zip = build_stored_zip(
            &[("a.txt", b"hello"), ("dir/", b"")],
            b"trailing PK\x05\x06 comment",
        );
        let packed = safe_unzip(&zip, 500, 1024, 1024).unwrap();
        assert_eq!(u32::from_le_bytes(packed[0..4].try_into().unwrap()), 2);
    }

    #[test]
    fn handles_zip64_eocd_and_extra_fields() {
        let mut out = Vec::new();
        let data = b"zip64-payload";
        let name = b"z64.txt";
        let crc = crc32_ieee(data);
        let lfh_off = 0u64;

        // LFH
        out.extend_from_slice(&LFH_SIG);
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        out.extend_from_slice(&METHOD_STORED.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(data);

        // CDFH with 0xFFFFFFFF sentinels + ZIP64 extra field (0x0001)
        let cd_off = out.len() as u64;
        let mut z64_extra = Vec::new();
        z64_extra.extend_from_slice(&0x0001u16.to_le_bytes());
        z64_extra.extend_from_slice(&24u16.to_le_bytes());
        z64_extra.extend_from_slice(&(data.len() as u64).to_le_bytes());
        z64_extra.extend_from_slice(&(data.len() as u64).to_le_bytes());
        z64_extra.extend_from_slice(&lfh_off.to_le_bytes());

        out.extend_from_slice(&CDFH_SIG);
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&FLAG_UTF8.to_le_bytes());
        out.extend_from_slice(&METHOD_STORED.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&(z64_extra.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(name);
        out.extend_from_slice(&z64_extra);
        let cd_size = (out.len() as u64) - cd_off;

        // ZIP64 EOCD
        let z64_eocd_off = out.len() as u64;
        out.extend_from_slice(&ZIP64_EOCD_SIG);
        out.extend_from_slice(&44u64.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&45u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes());
        out.extend_from_slice(&1u64.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_off.to_le_bytes());

        // ZIP64 EOCD Locator
        out.extend_from_slice(&ZIP64_LOCATOR_SIG);
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&z64_eocd_off.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());

        // Standard EOCD with 0xFFFF / 0xFFFFFFFF sentinels
        out.extend_from_slice(&EOCD_SIG);
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&u16::MAX.to_le_bytes());
        out.extend_from_slice(&u16::MAX.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&u32::MAX.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());

        let packed = safe_unzip(&out, 500, 1024, 1024).unwrap();
        assert_eq!(u32::from_le_bytes(packed[0..4].try_into().unwrap()), 1);
        assert!(packed.ends_with(data));
    }
}
