//! Cross-platform 16-byte SIMD byte-scanning and classification primitives.
//!
//! Backends:
//! - `wasm32` + `simd128` (`core::arch::wasm32::*`): WebAssembly SIMD128 runtime
//! - `x86_64` + `sse2` (`core::arch::x86_64::*`): Linux/macOS/Windows x86_64 servers & dev
//! - `aarch64` + `neon` (`core::arch::aarch64::*`): Apple Silicon iOS/iPadOS/macOS & ARM64 servers
//! - Portable SWAR `u64` / scalar fallback for all other targets
//!
//! Heavy SIMD loops are kept `#[inline(never)]` behind tiny inline wrappers so WASM code size
//! stays compact while preserving full SIMD throughput.

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
use core::arch::wasm32::*;

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
use core::arch::x86_64::*;

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
use core::arch::aarch64::*;

// =================================================================================================
// NEON helper: 16-lane byte MSB -> 16-bit bitmask (identical semantics to x86 _mm_movemask_epi8)

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline(always)]
unsafe fn neon_movemask(v: uint8x16_t) -> u32 {
    unsafe {
        // Shift bit 7 of each byte into bit 0..7 weights per 8-byte half, then horizontal add.
        const WEIGHTS: [u8; 16] = [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128];
        let w = vld1q_u8(WEIGHTS.as_ptr());
        let msb = vshrq_n_u8(v, 7);
        let masked = vmulq_u8(msb, w);
        let lo = vaddv_u8(vget_low_u8(masked)) as u32;
        let hi = vaddv_u8(vget_high_u8(masked)) as u32;
        lo | (hi << 8)
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline(always)]
unsafe fn neon_any_nonzero(v: uint8x16_t) -> bool {
    unsafe { vmaxvq_u8(v) != 0 }
}

// =================================================================================================
// SWAR u64 helpers (fallback for non-SIMD targets)

#[cfg(not(any(
    all(target_arch = "wasm32", target_feature = "simd128"),
    all(target_arch = "x86_64", target_feature = "sse2"),
    all(target_arch = "aarch64", target_feature = "neon"),
)))]
#[inline(always)]
fn swar_has_zero(x: u64) -> u64 {
    x.wrapping_sub(0x0101_0101_0101_0101) & !x & 0x8080_8080_8080_8080
}

#[cfg(not(any(
    all(target_arch = "wasm32", target_feature = "simd128"),
    all(target_arch = "x86_64", target_feature = "sse2"),
    all(target_arch = "aarch64", target_feature = "neon"),
)))]
#[inline(always)]
fn swar_splat(b: u8) -> u64 {
    (b as u64).wrapping_mul(0x0101_0101_0101_0101)
}

// =================================================================================================
// 1. find_byte

#[inline]
pub fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            if haystack[i] == needle {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_byte_simd(haystack, needle)
}

#[inline(never)]
fn find_byte_simd(haystack: &[u8], needle: u8) -> Option<usize> {
    let n = haystack.len();
    #[allow(unused_assignments)]
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let splat = u8x16_splat(needle);
        let ptr = haystack.as_ptr();
        let v0 = unsafe { v128_load(ptr as *const v128) };
        let m0 = u8x16_bitmask(u8x16_eq(v0, splat));
        if m0 != 0 {
            return Some(m0.trailing_zeros() as usize);
        }
        i = 16;
        while i + 32 <= n {
            let va = unsafe { v128_load(ptr.add(i) as *const v128) };
            let vb = unsafe { v128_load(ptr.add(i + 16) as *const v128) };
            let eqa = u8x16_eq(va, splat);
            let eqb = u8x16_eq(vb, splat);
            if v128_any_true(v128_or(eqa, eqb)) {
                let ma = u8x16_bitmask(eqa);
                if ma != 0 {
                    return Some(i + ma.trailing_zeros() as usize);
                }
                let mb = u8x16_bitmask(eqb);
                return Some(i + 16 + mb.trailing_zeros() as usize);
            }
            i += 32;
        }
        if i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let m = u8x16_bitmask(u8x16_eq(v, splat));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let splat = _mm_set1_epi8(needle as i8);
        let ptr = haystack.as_ptr();
        let v0 = _mm_loadu_si128(ptr as *const __m128i);
        let m0 = _mm_movemask_epi8(_mm_cmpeq_epi8(v0, splat)) as u32;
        if m0 != 0 {
            return Some(m0.trailing_zeros() as usize);
        }
        i = 16;
        while i + 32 <= n {
            let va = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let vb = _mm_loadu_si128(ptr.add(i + 16) as *const __m128i);
            let ma = _mm_movemask_epi8(_mm_cmpeq_epi8(va, splat)) as u32;
            let mb = _mm_movemask_epi8(_mm_cmpeq_epi8(vb, splat)) as u32;
            let comb = ma | (mb << 16);
            if comb != 0 {
                return Some(i + comb.trailing_zeros() as usize);
            }
            i += 32;
        }
        if i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let m = _mm_movemask_epi8(_mm_cmpeq_epi8(v, splat)) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let splat = vdupq_n_u8(needle);
        let ptr = haystack.as_ptr();
        while i + 32 <= n {
            let va = vld1q_u8(ptr.add(i));
            let vb = vld1q_u8(ptr.add(i + 16));
            let eqa = vceqq_u8(va, splat);
            let eqb = vceqq_u8(vb, splat);
            if neon_any_nonzero(vorrq_u8(eqa, eqb)) {
                let ma = neon_movemask(eqa);
                if ma != 0 {
                    return Some(i + ma.trailing_zeros() as usize);
                }
                let mb = neon_movemask(eqb);
                return Some(i + 16 + mb.trailing_zeros() as usize);
            }
            i += 32;
        }
        if i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let eq = vceqq_u8(v, splat);
            if neon_any_nonzero(eq) {
                return Some(i + neon_movemask(eq).trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon"),
    )))]
    {
        let pat = swar_splat(needle);
        while i + 8 <= n {
            let w = u64::from_le_bytes(haystack[i..i + 8].try_into().unwrap());
            let m = swar_has_zero(w ^ pat);
            if m != 0 {
                return Some(i + (m.trailing_zeros() >> 3) as usize);
            }
            i += 8;
        }
    }

    while i < n {
        if haystack[i] == needle {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 2. find_byte2

#[inline]
pub fn find_byte2(haystack: &[u8], a: u8, b: u8) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            let ch = haystack[i];
            if ch == a || ch == b {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_byte2_simd(haystack, a, b)
}

#[inline(never)]
fn find_byte2_simd(haystack: &[u8], a: u8, b: u8) -> Option<usize> {
    let n = haystack.len();
    #[allow(unused_assignments)]
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let va = u8x16_splat(a);
        let vb = u8x16_splat(b);
        let ptr = haystack.as_ptr();
        let v0 = unsafe { v128_load(ptr as *const v128) };
        let m0 = u8x16_bitmask(v128_or(u8x16_eq(v0, va), u8x16_eq(v0, vb)));
        if m0 != 0 {
            return Some(m0.trailing_zeros() as usize);
        }
        i = 16;
        while i + 32 <= n {
            let w0 = unsafe { v128_load(ptr.add(i) as *const v128) };
            let w1 = unsafe { v128_load(ptr.add(i + 16) as *const v128) };
            let h0 = v128_or(u8x16_eq(w0, va), u8x16_eq(w0, vb));
            let h1 = v128_or(u8x16_eq(w1, va), u8x16_eq(w1, vb));
            if v128_any_true(v128_or(h0, h1)) {
                let m0 = u8x16_bitmask(h0);
                if m0 != 0 {
                    return Some(i + m0.trailing_zeros() as usize);
                }
                let m1 = u8x16_bitmask(h1);
                return Some(i + 16 + m1.trailing_zeros() as usize);
            }
            i += 32;
        }
        if i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let m = u8x16_bitmask(v128_or(u8x16_eq(v, va), u8x16_eq(v, vb)));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let va = _mm_set1_epi8(a as i8);
        let vb = _mm_set1_epi8(b as i8);
        let ptr = haystack.as_ptr();
        while i + 32 <= n {
            let w0 = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let w1 = _mm_loadu_si128(ptr.add(i + 16) as *const __m128i);
            let h0 = _mm_or_si128(_mm_cmpeq_epi8(w0, va), _mm_cmpeq_epi8(w0, vb));
            let h1 = _mm_or_si128(_mm_cmpeq_epi8(w1, va), _mm_cmpeq_epi8(w1, vb));
            let m0 = _mm_movemask_epi8(h0) as u32;
            let m1 = _mm_movemask_epi8(h1) as u32;
            let comb = m0 | (m1 << 16);
            if comb != 0 {
                return Some(i + comb.trailing_zeros() as usize);
            }
            i += 32;
        }
        if i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let m = _mm_movemask_epi8(_mm_or_si128(_mm_cmpeq_epi8(v, va), _mm_cmpeq_epi8(v, vb)))
                as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let va = vdupq_n_u8(a);
        let vb = vdupq_n_u8(b);
        let ptr = haystack.as_ptr();
        while i + 32 <= n {
            let w0 = vld1q_u8(ptr.add(i));
            let w1 = vld1q_u8(ptr.add(i + 16));
            let h0 = vorrq_u8(vceqq_u8(w0, va), vceqq_u8(w0, vb));
            let h1 = vorrq_u8(vceqq_u8(w1, va), vceqq_u8(w1, vb));
            if neon_any_nonzero(vorrq_u8(h0, h1)) {
                let m0 = neon_movemask(h0);
                if m0 != 0 {
                    return Some(i + m0.trailing_zeros() as usize);
                }
                return Some(i + 16 + neon_movemask(h1).trailing_zeros() as usize);
            }
            i += 32;
        }
        if i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let h = vorrq_u8(vceqq_u8(v, va), vceqq_u8(v, vb));
            if neon_any_nonzero(h) {
                return Some(i + neon_movemask(h).trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon"),
    )))]
    {
        let pa = swar_splat(a);
        let pb = swar_splat(b);
        while i + 8 <= n {
            let w = u64::from_le_bytes(haystack[i..i + 8].try_into().unwrap());
            let m = swar_has_zero(w ^ pa) | swar_has_zero(w ^ pb);
            if m != 0 {
                return Some(i + (m.trailing_zeros() >> 3) as usize);
            }
            i += 8;
        }
    }

    while i < n {
        let ch = haystack[i];
        if ch == a || ch == b {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 3. find_byte3

#[inline]
pub fn find_byte3(haystack: &[u8], a: u8, b: u8, c: u8) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            let ch = haystack[i];
            if ch == a || ch == b || ch == c {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_byte3_simd(haystack, a, b, c)
}

#[inline(never)]
fn find_byte3_simd(haystack: &[u8], a: u8, b: u8, c: u8) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let va = u8x16_splat(a);
        let vb = u8x16_splat(b);
        let vc = u8x16_splat(c);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let hit = v128_or(v128_or(u8x16_eq(v, va), u8x16_eq(v, vb)), u8x16_eq(v, vc));
            let m = u8x16_bitmask(hit);
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let va = _mm_set1_epi8(a as i8);
        let vb = _mm_set1_epi8(b as i8);
        let vc = _mm_set1_epi8(c as i8);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let hit = _mm_or_si128(
                _mm_or_si128(_mm_cmpeq_epi8(v, va), _mm_cmpeq_epi8(v, vb)),
                _mm_cmpeq_epi8(v, vc),
            );
            let m = _mm_movemask_epi8(hit) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let va = vdupq_n_u8(a);
        let vb = vdupq_n_u8(b);
        let vc = vdupq_n_u8(c);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let hit = vorrq_u8(vorrq_u8(vceqq_u8(v, va), vceqq_u8(v, vb)), vceqq_u8(v, vc));
            if neon_any_nonzero(hit) {
                return Some(i + neon_movemask(hit).trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon"),
    )))]
    {
        let pa = swar_splat(a);
        let pb = swar_splat(b);
        let pc = swar_splat(c);
        while i + 8 <= n {
            let w = u64::from_le_bytes(haystack[i..i + 8].try_into().unwrap());
            let m = swar_has_zero(w ^ pa) | swar_has_zero(w ^ pb) | swar_has_zero(w ^ pc);
            if m != 0 {
                return Some(i + (m.trailing_zeros() >> 3) as usize);
            }
            i += 8;
        }
    }

    while i < n {
        let ch = haystack[i];
        if ch == a || ch == b || ch == c {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 4. find_byte4

#[inline]
pub fn find_byte4(haystack: &[u8], a: u8, b: u8, c: u8, d: u8) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            let ch = haystack[i];
            if ch == a || ch == b || ch == c || ch == d {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_byte4_simd(haystack, a, b, c, d)
}

#[inline(never)]
fn find_byte4_simd(haystack: &[u8], a: u8, b: u8, c: u8, d: u8) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let va = u8x16_splat(a);
        let vb = u8x16_splat(b);
        let vc = u8x16_splat(c);
        let vd = u8x16_splat(d);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let hit = v128_or(
                v128_or(u8x16_eq(v, va), u8x16_eq(v, vb)),
                v128_or(u8x16_eq(v, vc), u8x16_eq(v, vd)),
            );
            let m = u8x16_bitmask(hit);
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let va = _mm_set1_epi8(a as i8);
        let vb = _mm_set1_epi8(b as i8);
        let vc = _mm_set1_epi8(c as i8);
        let vd = _mm_set1_epi8(d as i8);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let hit = _mm_or_si128(
                _mm_or_si128(_mm_cmpeq_epi8(v, va), _mm_cmpeq_epi8(v, vb)),
                _mm_or_si128(_mm_cmpeq_epi8(v, vc), _mm_cmpeq_epi8(v, vd)),
            );
            let m = _mm_movemask_epi8(hit) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let va = vdupq_n_u8(a);
        let vb = vdupq_n_u8(b);
        let vc = vdupq_n_u8(c);
        let vd = vdupq_n_u8(d);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let hit = vorrq_u8(
                vorrq_u8(vceqq_u8(v, va), vceqq_u8(v, vb)),
                vorrq_u8(vceqq_u8(v, vc), vceqq_u8(v, vd)),
            );
            if neon_any_nonzero(hit) {
                return Some(i + neon_movemask(hit).trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon"),
    )))]
    {
        let pa = swar_splat(a);
        let pb = swar_splat(b);
        let pc = swar_splat(c);
        let pd = swar_splat(d);
        while i + 8 <= n {
            let w = u64::from_le_bytes(haystack[i..i + 8].try_into().unwrap());
            let m = swar_has_zero(w ^ pa)
                | swar_has_zero(w ^ pb)
                | swar_has_zero(w ^ pc)
                | swar_has_zero(w ^ pd);
            if m != 0 {
                return Some(i + (m.trailing_zeros() >> 3) as usize);
            }
            i += 8;
        }
    }

    while i < n {
        let ch = haystack[i];
        if ch == a || ch == b || ch == c || ch == d {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 5. find_escape_expression (&, <, >, ", ', `, =)

#[inline]
pub fn find_escape_expression(haystack: &[u8]) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            if matches!(haystack[i], b'&' | b'<' | b'>' | b'"' | b'\'' | b'`' | b'=') {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_escape_expression_simd(haystack)
}

#[inline(never)]
fn find_escape_expression_simd(haystack: &[u8]) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        // 2-table nibble LUT with zero false positives:
        //   hi=2 (0x01): lo in {2 ("), 6 (&), 7 (')}
        //   hi=3 (0x02): lo in {C (<), D (=), E (>)}
        //   hi=6 (0x04): lo == 0 (`)
        const HI_LUT: v128 = u8x16(0, 0, 1, 2, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        const LO_LUT: v128 = u8x16(4, 0, 1, 0, 0, 0, 1, 1, 0, 0, 0, 0, 2, 2, 2, 0);
        let mask_0f = u8x16_splat(0x0f);
        let zero = u8x16_splat(0);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let lo = v128_and(v, mask_0f);
            let hi = u8x16_shr(v, 4);
            let hit = v128_and(i8x16_swizzle(LO_LUT, lo), i8x16_swizzle(HI_LUT, hi));
            let m = u8x16_bitmask(i8x16_ne(hit, zero));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        // SSE2: '<', '=', '>' are contiguous (0x3C..=0x3E), '&', '\'' contiguous (0x26..=0x27).
        let v_quot = _mm_set1_epi8(b'"' as i8);
        let v_tick = _mm_set1_epi8(b'`' as i8);
        let v_amp = _mm_set1_epi8(b'&' as i8);
        let v_apos = _mm_set1_epi8(b'\'' as i8);
        let v_lt = _mm_set1_epi8(b'<' as i8);
        let v_eq = _mm_set1_epi8(b'=' as i8);
        let v_gt = _mm_set1_epi8(b'>' as i8);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let h1 = _mm_or_si128(_mm_cmpeq_epi8(v, v_quot), _mm_cmpeq_epi8(v, v_tick));
            let h2 = _mm_or_si128(_mm_cmpeq_epi8(v, v_amp), _mm_cmpeq_epi8(v, v_apos));
            let h3 = _mm_or_si128(
                _mm_cmpeq_epi8(v, v_lt),
                _mm_or_si128(_mm_cmpeq_epi8(v, v_eq), _mm_cmpeq_epi8(v, v_gt)),
            );
            let m = _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(h1, h2), h3)) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        const HI: [u8; 16] = [0, 0, 1, 2, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        const LO: [u8; 16] = [4, 0, 1, 0, 0, 0, 1, 1, 0, 0, 0, 0, 2, 2, 2, 0];
        let hi_lut = vld1q_u8(HI.as_ptr());
        let lo_lut = vld1q_u8(LO.as_ptr());
        let mask_0f = vdupq_n_u8(0x0f);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let hit = vandq_u8(
                vqtbl1q_u8(lo_lut, vandq_u8(v, mask_0f)),
                vqtbl1q_u8(hi_lut, vshrq_n_u8(v, 4)),
            );
            if neon_any_nonzero(hit) {
                let mask = vtstq_u8(hit, hit);
                return Some(i + neon_movemask(mask).trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    while i < n {
        if matches!(haystack[i], b'&' | b'<' | b'>' | b'"' | b'\'' | b'`' | b'=') {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 6. find_json_str_special (", \, or < 0x20)

#[inline]
pub fn find_json_str_special(haystack: &[u8]) -> Option<usize> {
    let n = haystack.len();
    let quick = n.min(8);
    let mut i = 0usize;
    while i < quick {
        let b = haystack[i];
        if b == b'"' || b == b'\\' || b < 0x20 {
            return Some(i);
        }
        i += 1;
    }
    if i == n {
        return None;
    }
    find_json_str_special_simd(haystack, i)
}

#[inline(never)]
fn find_json_str_special_simd(haystack: &[u8], mut i: usize) -> Option<usize> {
    let n = haystack.len();

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        if i + 16 <= n {
            let quote = u8x16_splat(b'"');
            let slash = u8x16_splat(b'\\');
            let ctrl = u8x16_splat(0x20);
            let ptr = haystack.as_ptr();
            while i + 16 <= n {
                let v = unsafe { v128_load(ptr.add(i) as *const v128) };
                let hit = v128_or(
                    v128_or(u8x16_eq(v, quote), u8x16_eq(v, slash)),
                    u8x16_lt(v, ctrl),
                );
                let m = u8x16_bitmask(hit);
                if m != 0 {
                    return Some(i + m.trailing_zeros() as usize);
                }
                i += 16;
            }
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        if i + 16 <= n {
            let quote = _mm_set1_epi8(b'"' as i8);
            let slash = _mm_set1_epi8(b'\\' as i8);
            // Unsigned `v < 0x20` via `subs_epu8(0x1f, v)`? Even simpler: `min_epu8(v, 0x1f) == v`
            // Wait: `min_epu8(v, 0x1f) == v` is true iff unsigned `v <= 0x1f` (i.e. `v < 0x20`)!
            let ctrl_max = _mm_set1_epi8(0x1f);
            let ptr = haystack.as_ptr();
            while i + 16 <= n {
                let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
                let is_ctrl = _mm_cmpeq_epi8(_mm_min_epu8(v, ctrl_max), v);
                let hit = _mm_or_si128(
                    _mm_or_si128(_mm_cmpeq_epi8(v, quote), _mm_cmpeq_epi8(v, slash)),
                    is_ctrl,
                );
                let m = _mm_movemask_epi8(hit) as u32;
                if m != 0 {
                    return Some(i + m.trailing_zeros() as usize);
                }
                i += 16;
            }
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        if i + 16 <= n {
            let quote = vdupq_n_u8(b'"');
            let slash = vdupq_n_u8(b'\\');
            let ctrl = vdupq_n_u8(0x20);
            let ptr = haystack.as_ptr();
            while i + 16 <= n {
                let v = vld1q_u8(ptr.add(i));
                let hit = vorrq_u8(
                    vorrq_u8(vceqq_u8(v, quote), vceqq_u8(v, slash)),
                    vcltq_u8(v, ctrl),
                );
                if neon_any_nonzero(hit) {
                    return Some(i + neon_movemask(hit).trailing_zeros() as usize);
                }
                i += 16;
            }
        }
    }

    while i < n {
        let b = haystack[i];
        if b == b'"' || b == b'\\' || b < 0x20 {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 7. skip_json_ws (' ', '\t', '\n', '\r')

#[inline]
pub fn skip_json_ws(bytes: &[u8], mut pos: usize) -> usize {
    let n = bytes.len();
    if pos >= n || !matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
        return pos;
    }
    pos += 1;
    if pos >= n || !matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
        return pos;
    }
    skip_json_ws_simd(bytes, pos)
}

#[inline(never)]
fn skip_json_ws_simd(bytes: &[u8], mut pos: usize) -> usize {
    let n = bytes.len();

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        if pos + 16 <= n {
            let sp = u8x16_splat(b' ');
            let tab = u8x16_splat(b'\t');
            let lf = u8x16_splat(b'\n');
            let cr = u8x16_splat(b'\r');
            let ptr = bytes.as_ptr();
            while pos + 16 <= n {
                let v = unsafe { v128_load(ptr.add(pos) as *const v128) };
                let ws = v128_or(
                    v128_or(u8x16_eq(v, sp), u8x16_eq(v, tab)),
                    v128_or(u8x16_eq(v, lf), u8x16_eq(v, cr)),
                );
                let non_ws = (u8x16_bitmask(ws) as u32) ^ 0xffff;
                if non_ws != 0 {
                    return pos + non_ws.trailing_zeros() as usize;
                }
                pos += 16;
            }
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        if pos + 16 <= n {
            let sp = _mm_set1_epi8(b' ' as i8);
            let tab = _mm_set1_epi8(b'\t' as i8);
            let lf = _mm_set1_epi8(b'\n' as i8);
            let cr = _mm_set1_epi8(b'\r' as i8);
            let ptr = bytes.as_ptr();
            while pos + 16 <= n {
                let v = _mm_loadu_si128(ptr.add(pos) as *const __m128i);
                let ws = _mm_or_si128(
                    _mm_or_si128(_mm_cmpeq_epi8(v, sp), _mm_cmpeq_epi8(v, tab)),
                    _mm_or_si128(_mm_cmpeq_epi8(v, lf), _mm_cmpeq_epi8(v, cr)),
                );
                let non_ws = (_mm_movemask_epi8(ws) as u32) ^ 0xffff;
                if non_ws != 0 {
                    return pos + non_ws.trailing_zeros() as usize;
                }
                pos += 16;
            }
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        if pos + 16 <= n {
            let sp = vdupq_n_u8(b' ');
            let tab = vdupq_n_u8(b'\t');
            let lf = vdupq_n_u8(b'\n');
            let cr = vdupq_n_u8(b'\r');
            let ptr = bytes.as_ptr();
            while pos + 16 <= n {
                let v = vld1q_u8(ptr.add(pos));
                let ws = vorrq_u8(
                    vorrq_u8(vceqq_u8(v, sp), vceqq_u8(v, tab)),
                    vorrq_u8(vceqq_u8(v, lf), vceqq_u8(v, cr)),
                );
                let non_ws = neon_movemask(ws) ^ 0xffff;
                if non_ws != 0 {
                    return pos + non_ws.trailing_zeros() as usize;
                }
                pos += 16;
            }
        }
    }

    while pos < n && matches!(bytes[pos], b' ' | b'\t' | b'\n' | b'\r') {
        pos += 1;
    }
    pos
}

// =================================================================================================
// 8. advance_plaintext_verbatim & find_plaintext_break

#[inline]
pub fn advance_plaintext_verbatim(bytes: &[u8], start: usize) -> usize {
    let n = bytes.len();
    if start + 16 > n {
        if let Some(rel) = find_plaintext_break(&bytes[start + 1..]) {
            return start + 1 + rel;
        }
        return n;
    }
    advance_plaintext_verbatim_simd(bytes, start)
}

#[inline(never)]
fn advance_plaintext_verbatim_simd(bytes: &[u8], start: usize) -> usize {
    let n = bytes.len();
    #[cfg_attr(
        not(any(
            all(target_arch = "wasm32", target_feature = "simd128"),
            all(target_arch = "x86_64", target_feature = "sse2"),
            all(target_arch = "aarch64", target_feature = "neon"),
        )),
        allow(unused_mut)
    )]
    let mut i = start;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let lt = u8x16_splat(b'<');
        let amp = u8x16_splat(b'&');
        let tab = u8x16_splat(b'\t');
        let lf = u8x16_splat(b'\n');
        let sp = u8x16_splat(b' ');
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let brk = v128_or(
                v128_or(u8x16_eq(v, lt), u8x16_eq(v, amp)),
                v128_or(u8x16_eq(v, tab), u8x16_eq(v, lf)),
            );
            let break_mask = u8x16_bitmask(brk) as u32;
            let space_mask = u8x16_bitmask(u8x16_eq(v, sp)) as u32;
            let bad = break_mask
                | (space_mask & (space_mask >> 1))
                | (space_mask & (break_mask >> 1));
            if bad == 0 {
                if (space_mask & 0x8000) == 0 {
                    i += 16;
                    continue;
                }
                i += 15;
                return i;
            }
            i += bad.trailing_zeros() as usize;
            return i;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let lt = _mm_set1_epi8(b'<' as i8);
        let amp = _mm_set1_epi8(b'&' as i8);
        let tab = _mm_set1_epi8(b'\t' as i8);
        let lf = _mm_set1_epi8(b'\n' as i8);
        let sp = _mm_set1_epi8(b' ' as i8);
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let brk = _mm_or_si128(
                _mm_or_si128(_mm_cmpeq_epi8(v, lt), _mm_cmpeq_epi8(v, amp)),
                _mm_or_si128(_mm_cmpeq_epi8(v, tab), _mm_cmpeq_epi8(v, lf)),
            );
            let break_mask = _mm_movemask_epi8(brk) as u32;
            let space_mask = _mm_movemask_epi8(_mm_cmpeq_epi8(v, sp)) as u32;
            let bad = break_mask
                | (space_mask & (space_mask >> 1))
                | (space_mask & (break_mask >> 1));
            if bad == 0 {
                if (space_mask & 0x8000) == 0 {
                    i += 16;
                    continue;
                }
                i += 15;
                return i;
            }
            i += bad.trailing_zeros() as usize;
            return i;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let lt = vdupq_n_u8(b'<');
        let amp = vdupq_n_u8(b'&');
        let tab = vdupq_n_u8(b'\t');
        let lf = vdupq_n_u8(b'\n');
        let sp = vdupq_n_u8(b' ');
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let brk = vorrq_u8(
                vorrq_u8(vceqq_u8(v, lt), vceqq_u8(v, amp)),
                vorrq_u8(vceqq_u8(v, tab), vceqq_u8(v, lf)),
            );
            let break_mask = neon_movemask(brk);
            let space_mask = neon_movemask(vceqq_u8(v, sp));
            let bad = break_mask
                | (space_mask & (space_mask >> 1))
                | (space_mask & (break_mask >> 1));
            if bad == 0 {
                if (space_mask & 0x8000) == 0 {
                    i += 16;
                    continue;
                }
                i += 15;
                return i;
            }
            i += bad.trailing_zeros() as usize;
            return i;
        }
    }

    if i == start {
        if let Some(rel) = find_plaintext_break(&bytes[i + 1..]) {
            return i + 1 + rel;
        }
        return n;
    }
    while i < n && (bytes[i] & 0xC0) == 0x80 {
        i += 1;
    }
    i
}

#[inline]
pub fn find_plaintext_break(haystack: &[u8]) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            if matches!(haystack[i], b'<' | b'&' | b' ' | b'\t' | b'\n') {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_plaintext_break_simd(haystack)
}

#[inline(never)]
fn find_plaintext_break_simd(haystack: &[u8]) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        const HI_LUT: v128 = u8x16(1, 0, 2, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        const LO_LUT: v128 = u8x16(2, 0, 0, 0, 0, 0, 2, 0, 0, 1, 1, 0, 4, 0, 0, 0);
        let mask_0f = u8x16_splat(0x0f);
        let zero = u8x16_splat(0);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let lo = v128_and(v, mask_0f);
            let hi = u8x16_shr(v, 4);
            let hit = v128_and(i8x16_swizzle(LO_LUT, lo), i8x16_swizzle(HI_LUT, hi));
            let m = u8x16_bitmask(i8x16_ne(hit, zero));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let lt = _mm_set1_epi8(b'<' as i8);
        let amp = _mm_set1_epi8(b'&' as i8);
        let sp = _mm_set1_epi8(b' ' as i8);
        let tab = _mm_set1_epi8(b'\t' as i8);
        let lf = _mm_set1_epi8(b'\n' as i8);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let hit = _mm_or_si128(
                _mm_or_si128(_mm_cmpeq_epi8(v, lt), _mm_cmpeq_epi8(v, amp)),
                _mm_or_si128(
                    _mm_cmpeq_epi8(v, sp),
                    _mm_or_si128(_mm_cmpeq_epi8(v, tab), _mm_cmpeq_epi8(v, lf)),
                ),
            );
            let m = _mm_movemask_epi8(hit) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        const HI: [u8; 16] = [1, 0, 2, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        const LO: [u8; 16] = [2, 0, 0, 0, 0, 0, 2, 0, 0, 1, 1, 0, 4, 0, 0, 0];
        let hi_lut = vld1q_u8(HI.as_ptr());
        let lo_lut = vld1q_u8(LO.as_ptr());
        let mask_0f = vdupq_n_u8(0x0f);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let hit = vandq_u8(
                vqtbl1q_u8(lo_lut, vandq_u8(v, mask_0f)),
                vqtbl1q_u8(hi_lut, vshrq_n_u8(v, 4)),
            );
            if neon_any_nonzero(hit) {
                let mask = vtstq_u8(hit, hit);
                return Some(i + neon_movemask(mask).trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    while i < n {
        if matches!(haystack[i], b'<' | b'&' | b' ' | b'\t' | b'\n') {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 9. find_ascii_ws_or_non_ascii & find_ascii_non_ws_or_non_ascii

#[inline]
pub fn find_ascii_ws_or_non_ascii(haystack: &[u8]) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            let b = haystack[i];
            if b >= 0x80 || b == b' ' || (b >= 0x09 && b <= 0x0d) {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_ascii_ws_or_non_ascii_simd(haystack)
}

#[inline(never)]
fn find_ascii_ws_or_non_ascii_simd(haystack: &[u8]) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let sp = u8x16_splat(b' ');
        let c09 = u8x16_splat(0x09);
        let c05 = u8x16_splat(5);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let is_ws = v128_or(u8x16_eq(v, sp), u8x16_lt(u8x16_sub(v, c09), c05));
            let m = u8x16_bitmask(v128_or(is_ws, v));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let sp = _mm_set1_epi8(b' ' as i8);
        let c09 = _mm_set1_epi8(0x09);
        let c04 = _mm_set1_epi8(0x04);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let shifted = _mm_sub_epi8(v, c09);
            let in_ctrl_ws = _mm_cmpeq_epi8(_mm_min_epu8(shifted, c04), shifted);
            let hit = _mm_or_si128(_mm_or_si128(_mm_cmpeq_epi8(v, sp), in_ctrl_ws), v);
            let m = _mm_movemask_epi8(hit) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let sp = vdupq_n_u8(b' ');
        let c09 = vdupq_n_u8(0x09);
        let c05 = vdupq_n_u8(5);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let is_ws = vorrq_u8(vceqq_u8(v, sp), vcltq_u8(vsubq_u8(v, c09), c05));
            let m = neon_movemask(vorrq_u8(is_ws, v));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    while i < n {
        let b = haystack[i];
        if b >= 0x80 || b == b' ' || (b >= 0x09 && b <= 0x0d) {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[inline]
pub fn find_ascii_non_ws_or_non_ascii(haystack: &[u8]) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            let b = haystack[i];
            if b >= 0x80 || !(b == b' ' || (b >= 0x09 && b <= 0x0d)) {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_ascii_non_ws_or_non_ascii_simd(haystack)
}

#[inline(never)]
fn find_ascii_non_ws_or_non_ascii_simd(haystack: &[u8]) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let sp = u8x16_splat(b' ');
        let c09 = u8x16_splat(0x09);
        let c05 = u8x16_splat(5);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let is_ws = v128_or(u8x16_eq(v, sp), u8x16_lt(u8x16_sub(v, c09), c05));
            let m = (u8x16_bitmask(is_ws) as u32) ^ 0xffff;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let sp = _mm_set1_epi8(b' ' as i8);
        let c09 = _mm_set1_epi8(0x09);
        let c04 = _mm_set1_epi8(0x04);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let shifted = _mm_sub_epi8(v, c09);
            let in_ctrl_ws = _mm_cmpeq_epi8(_mm_min_epu8(shifted, c04), shifted);
            let is_ws = _mm_or_si128(_mm_cmpeq_epi8(v, sp), in_ctrl_ws);
            let m = (_mm_movemask_epi8(is_ws) as u32) ^ 0xffff;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let sp = vdupq_n_u8(b' ');
        let c09 = vdupq_n_u8(0x09);
        let c05 = vdupq_n_u8(5);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let is_ws = vorrq_u8(vceqq_u8(v, sp), vcltq_u8(vsubq_u8(v, c09), c05));
            let m = neon_movemask(is_ws) ^ 0xffff;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    while i < n {
        let b = haystack[i];
        if b >= 0x80 || !(b == b' ' || (b >= 0x09 && b <= 0x0d)) {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 10. count_utf8_chars & count_utf16_units (with vector-lane block reduction!)

#[inline]
pub fn count_utf8_chars(bytes: &[u8]) -> usize {
    if bytes.len() < 16 {
        let mut count = 0usize;
        for &b in bytes {
            if (b as i8) > -65 {
                count += 1;
            }
        }
        return count;
    }
    count_utf8_chars_simd(bytes)
}

#[inline(never)]
fn count_utf8_chars_simd(bytes: &[u8]) -> usize {
    let n = bytes.len();
    let mut i = 0usize;
    let mut count = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        // Accumulate non-continuation bytes directly in 16 x u8 vector lanes (up to 255 blocks
        // before horizontal reduction via extadd_pairwise -> zero per-16B bitmask/popcnt!).
        let cont_bound = i8x16_splat(-65);
        let zero = u8x16_splat(0);
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let mut acc = zero;
            let mut chunks = 0u32;
            while i + 16 <= n && chunks < 255 {
                let v = unsafe { v128_load(ptr.add(i) as *const v128) };
                // `i8x16_gt` produces 0xFF (-1) for lead/ASCII bytes, 0x00 for continuations.
                acc = i8x16_sub(acc, i8x16_gt(v, cont_bound));
                i += 16;
                chunks += 1;
            }
            let sum16 = u16x8_extadd_pairwise_u8x16(acc);
            let sum32 = u32x4_extadd_pairwise_u16x8(sum16);
            count += (u32x4_extract_lane::<0>(sum32)
                + u32x4_extract_lane::<1>(sum32)
                + u32x4_extract_lane::<2>(sum32)
                + u32x4_extract_lane::<3>(sum32)) as usize;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let cont_bound = _mm_set1_epi8(-65);
        let zero = _mm_setzero_si128();
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let mut acc = zero;
            let mut chunks = 0u32;
            while i + 16 <= n && chunks < 255 {
                let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
                acc = _mm_sub_epi8(acc, _mm_cmpgt_epi8(v, cont_bound));
                i += 16;
                chunks += 1;
            }
            // `_mm_sad_epu8(acc, 0)` horizontally sums low 8 bytes & high 8 bytes into two u64 lanes!
            let sad = _mm_sad_epu8(acc, zero);
            let lo = _mm_cvtsi128_si64(sad) as usize;
            let hi = _mm_cvtsi128_si64(_mm_srli_si128(sad, 8)) as usize;
            count += lo + hi;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let cont_bound = vdupq_n_s8(-65);
        let zero = vdupq_n_u8(0);
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let mut acc = zero;
            let mut chunks = 0u32;
            while i + 16 <= n && chunks < 255 {
                let v = vld1q_s8(ptr.add(i) as *const i8);
                let gt = vcgtq_s8(v, cont_bound);
                acc = vsubq_u8(acc, gt);
                i += 16;
                chunks += 1;
            }
            count += vaddlvq_u8(acc) as usize;
        }
    }

    while i < n {
        if (bytes[i] as i8) > -65 {
            count += 1;
        }
        i += 1;
    }
    count
}

#[inline]
pub fn count_utf16_units(bytes: &[u8]) -> usize {
    if bytes.len() < 16 {
        let mut count = 0usize;
        for &b in bytes {
            if (b as i8) > -65 {
                count += 1;
                if b >= 0xf0 {
                    count += 1;
                }
            }
        }
        return count;
    }
    count_utf16_units_simd(bytes)
}

#[inline(never)]
fn count_utf16_units_simd(bytes: &[u8]) -> usize {
    let n = bytes.len();
    let mut i = 0usize;
    let mut count = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let cont_bound = i8x16_splat(-65);
        let four_bound = u8x16_splat(0xef);
        let zero = u8x16_splat(0);
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let mut acc = zero;
            let mut chunks = 0u32;
            // Each lane can add at most 2 per chunk (4-byte lead byte), so max 127 chunks <= 254.
            while i + 16 <= n && chunks < 127 {
                let v = unsafe { v128_load(ptr.add(i) as *const v128) };
                acc = i8x16_sub(acc, i8x16_gt(v, cont_bound));
                acc = i8x16_sub(acc, u8x16_gt(v, four_bound));
                i += 16;
                chunks += 1;
            }
            let sum16 = u16x8_extadd_pairwise_u8x16(acc);
            let sum32 = u32x4_extadd_pairwise_u16x8(sum16);
            count += (u32x4_extract_lane::<0>(sum32)
                + u32x4_extract_lane::<1>(sum32)
                + u32x4_extract_lane::<2>(sum32)
                + u32x4_extract_lane::<3>(sum32)) as usize;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let cont_bound = _mm_set1_epi8(-65);
        // Unsigned `v >= 0xF0` <=> `max_epu8(v, 0xF0) == v`!
        let four_min = _mm_set1_epi8(0xf0u8 as i8);
        let zero = _mm_setzero_si128();
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let mut acc = zero;
            let mut chunks = 0u32;
            while i + 16 <= n && chunks < 127 {
                let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
                let starts = _mm_cmpgt_epi8(v, cont_bound);
                let extra = _mm_cmpeq_epi8(_mm_max_epu8(v, four_min), v);
                acc = _mm_sub_epi8(_mm_sub_epi8(acc, starts), extra);
                i += 16;
                chunks += 1;
            }
            let sad = _mm_sad_epu8(acc, zero);
            let lo = _mm_cvtsi128_si64(sad) as usize;
            let hi = _mm_cvtsi128_si64(_mm_srli_si128(sad, 8)) as usize;
            count += lo + hi;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let cont_bound = vdupq_n_s8(-65);
        let four_bound = vdupq_n_u8(0xef);
        let zero = vdupq_n_u8(0);
        let ptr = bytes.as_ptr();
        while i + 16 <= n {
            let mut acc = zero;
            let mut chunks = 0u32;
            while i + 16 <= n && chunks < 127 {
                let vu = vld1q_u8(ptr.add(i));
                let vs = vreinterpretq_s8_u8(vu);
                let starts = vcgtq_s8(vs, cont_bound);
                let extra = vcgtq_u8(vu, four_bound);
                acc = vsubq_u8(vsubq_u8(acc, starts), extra);
                i += 16;
                chunks += 1;
            }
            count += vaddlvq_u8(acc) as usize;
        }
    }

    while i < n {
        let b = bytes[i];
        if (b as i8) > -65 {
            count += 1;
            if b >= 0xf0 {
                count += 1;
            }
        }
        i += 1;
    }
    count
}

// =================================================================================================
// 11. scan_csv_chunk64

pub struct CsvChunkMasks {
    pub quotes: u64,
    pub delims: u64,
    pub non_ascii: u64,
}

#[inline]
pub fn scan_csv_chunk64(chunk: &[u8; 64]) -> CsvChunkMasks {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let ptr = chunk.as_ptr();
        let v0 = unsafe { v128_load(ptr as *const v128) };
        let v1 = unsafe { v128_load(ptr.add(16) as *const v128) };
        let v2 = unsafe { v128_load(ptr.add(32) as *const v128) };
        let v3 = unsafe { v128_load(ptr.add(48) as *const v128) };

        let quote = u8x16_splat(b'"');
        let comma = u8x16_splat(b',');
        let cr = u8x16_splat(b'\r');
        let lf = u8x16_splat(b'\n');

        let q0 = u8x16_bitmask(u8x16_eq(v0, quote)) as u32 as u64;
        let q1 = u8x16_bitmask(u8x16_eq(v1, quote)) as u32 as u64;
        let q2 = u8x16_bitmask(u8x16_eq(v2, quote)) as u32 as u64;
        let q3 = u8x16_bitmask(u8x16_eq(v3, quote)) as u32 as u64;

        let d0 = u8x16_bitmask(v128_or(
            u8x16_eq(v0, comma),
            v128_or(u8x16_eq(v0, cr), u8x16_eq(v0, lf)),
        )) as u32 as u64;
        let d1 = u8x16_bitmask(v128_or(
            u8x16_eq(v1, comma),
            v128_or(u8x16_eq(v1, cr), u8x16_eq(v1, lf)),
        )) as u32 as u64;
        let d2 = u8x16_bitmask(v128_or(
            u8x16_eq(v2, comma),
            v128_or(u8x16_eq(v2, cr), u8x16_eq(v2, lf)),
        )) as u32 as u64;
        let d3 = u8x16_bitmask(v128_or(
            u8x16_eq(v3, comma),
            v128_or(u8x16_eq(v3, cr), u8x16_eq(v3, lf)),
        )) as u32 as u64;

        let n0 = i8x16_bitmask(v0) as u32 as u64;
        let n1 = i8x16_bitmask(v1) as u32 as u64;
        let n2 = i8x16_bitmask(v2) as u32 as u64;
        let n3 = i8x16_bitmask(v3) as u32 as u64;

        return CsvChunkMasks {
            quotes: q0 | (q1 << 16) | (q2 << 32) | (q3 << 48),
            delims: d0 | (d1 << 16) | (d2 << 32) | (d3 << 48),
            non_ascii: n0 | (n1 << 16) | (n2 << 32) | (n3 << 48),
        };
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let ptr = chunk.as_ptr();
        let v0 = _mm_loadu_si128(ptr as *const __m128i);
        let v1 = _mm_loadu_si128(ptr.add(16) as *const __m128i);
        let v2 = _mm_loadu_si128(ptr.add(32) as *const __m128i);
        let v3 = _mm_loadu_si128(ptr.add(48) as *const __m128i);

        let quote = _mm_set1_epi8(b'"' as i8);
        let comma = _mm_set1_epi8(b',' as i8);
        let cr = _mm_set1_epi8(b'\r' as i8);
        let lf = _mm_set1_epi8(b'\n' as i8);

        let q0 = _mm_movemask_epi8(_mm_cmpeq_epi8(v0, quote)) as u32 as u64;
        let q1 = _mm_movemask_epi8(_mm_cmpeq_epi8(v1, quote)) as u32 as u64;
        let q2 = _mm_movemask_epi8(_mm_cmpeq_epi8(v2, quote)) as u32 as u64;
        let q3 = _mm_movemask_epi8(_mm_cmpeq_epi8(v3, quote)) as u32 as u64;

        let d0 = _mm_movemask_epi8(_mm_or_si128(
            _mm_cmpeq_epi8(v0, comma),
            _mm_or_si128(_mm_cmpeq_epi8(v0, cr), _mm_cmpeq_epi8(v0, lf)),
        )) as u32 as u64;
        let d1 = _mm_movemask_epi8(_mm_or_si128(
            _mm_cmpeq_epi8(v1, comma),
            _mm_or_si128(_mm_cmpeq_epi8(v1, cr), _mm_cmpeq_epi8(v1, lf)),
        )) as u32 as u64;
        let d2 = _mm_movemask_epi8(_mm_or_si128(
            _mm_cmpeq_epi8(v2, comma),
            _mm_or_si128(_mm_cmpeq_epi8(v2, cr), _mm_cmpeq_epi8(v2, lf)),
        )) as u32 as u64;
        let d3 = _mm_movemask_epi8(_mm_or_si128(
            _mm_cmpeq_epi8(v3, comma),
            _mm_or_si128(_mm_cmpeq_epi8(v3, cr), _mm_cmpeq_epi8(v3, lf)),
        )) as u32 as u64;

        let n0 = _mm_movemask_epi8(v0) as u32 as u64;
        let n1 = _mm_movemask_epi8(v1) as u32 as u64;
        let n2 = _mm_movemask_epi8(v2) as u32 as u64;
        let n3 = _mm_movemask_epi8(v3) as u32 as u64;

        return CsvChunkMasks {
            quotes: q0 | (q1 << 16) | (q2 << 32) | (q3 << 48),
            delims: d0 | (d1 << 16) | (d2 << 32) | (d3 << 48),
            non_ascii: n0 | (n1 << 16) | (n2 << 32) | (n3 << 48),
        };
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let ptr = chunk.as_ptr();
        let v0 = vld1q_u8(ptr);
        let v1 = vld1q_u8(ptr.add(16));
        let v2 = vld1q_u8(ptr.add(32));
        let v3 = vld1q_u8(ptr.add(48));

        let quote = vdupq_n_u8(b'"');
        let comma = vdupq_n_u8(b',');
        let cr = vdupq_n_u8(b'\r');
        let lf = vdupq_n_u8(b'\n');

        let q0 = neon_movemask(vceqq_u8(v0, quote)) as u64;
        let q1 = neon_movemask(vceqq_u8(v1, quote)) as u64;
        let q2 = neon_movemask(vceqq_u8(v2, quote)) as u64;
        let q3 = neon_movemask(vceqq_u8(v3, quote)) as u64;

        let d0 = neon_movemask(vorrq_u8(
            vceqq_u8(v0, comma),
            vorrq_u8(vceqq_u8(v0, cr), vceqq_u8(v0, lf)),
        )) as u64;
        let d1 = neon_movemask(vorrq_u8(
            vceqq_u8(v1, comma),
            vorrq_u8(vceqq_u8(v1, cr), vceqq_u8(v1, lf)),
        )) as u64;
        let d2 = neon_movemask(vorrq_u8(
            vceqq_u8(v2, comma),
            vorrq_u8(vceqq_u8(v2, cr), vceqq_u8(v2, lf)),
        )) as u64;
        let d3 = neon_movemask(vorrq_u8(
            vceqq_u8(v3, comma),
            vorrq_u8(vceqq_u8(v3, cr), vceqq_u8(v3, lf)),
        )) as u64;

        let n0 = neon_movemask(v0) as u64;
        let n1 = neon_movemask(v1) as u64;
        let n2 = neon_movemask(v2) as u64;
        let n3 = neon_movemask(v3) as u64;

        return CsvChunkMasks {
            quotes: q0 | (q1 << 16) | (q2 << 32) | (q3 << 48),
            delims: d0 | (d1 << 16) | (d2 << 32) | (d3 << 48),
            non_ascii: n0 | (n1 << 16) | (n2 << 32) | (n3 << 48),
        };
    }

    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon"),
    )))]
    {
        let mut quotes = 0u64;
        let mut delims = 0u64;
        let mut non_ascii = 0u64;
        for (idx, &b) in chunk.iter().enumerate() {
            let bit = 1u64 << idx;
            if b == b'"' {
                quotes |= bit;
            } else if b == b',' || b == b'\r' || b == b'\n' {
                delims |= bit;
            } else if b >= 0x80 {
                non_ascii |= bit;
            }
        }
        CsvChunkMasks {
            quotes,
            delims,
            non_ascii,
        }
    }
}

// =================================================================================================
// 12. scan_ascii_words_until_tag_or_utf8

#[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
#[inline]
fn ascii_word_bitmask(v: v128) -> u32 {
    let is_digit = u8x16_lt(u8x16_sub(v, u8x16_splat(b'0')), u8x16_splat(10));
    let lower = v128_or(v, u8x16_splat(0x20));
    let is_alpha = u8x16_lt(u8x16_sub(lower, u8x16_splat(b'a')), u8x16_splat(26));
    let is_under = u8x16_eq(v, u8x16_splat(b'_'));
    u8x16_bitmask(v128_or(v128_or(is_digit, is_alpha), is_under)) as u32
}

#[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
#[inline(always)]
unsafe fn ascii_word_bitmask_sse2(v: __m128i) -> u32 {
    unsafe {
        let d_off = _mm_sub_epi8(v, _mm_set1_epi8(b'0' as i8));
        let is_digit = _mm_cmpeq_epi8(_mm_min_epu8(d_off, _mm_set1_epi8(9)), d_off);
        let lower = _mm_or_si128(v, _mm_set1_epi8(0x20));
        let a_off = _mm_sub_epi8(lower, _mm_set1_epi8(b'a' as i8));
        let is_alpha = _mm_cmpeq_epi8(_mm_min_epu8(a_off, _mm_set1_epi8(25)), a_off);
        let is_under = _mm_cmpeq_epi8(v, _mm_set1_epi8(b'_' as i8));
        _mm_movemask_epi8(_mm_or_si128(_mm_or_si128(is_digit, is_alpha), is_under)) as u32
    }
}

#[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
#[inline(always)]
unsafe fn ascii_word_bitmask_neon(v: uint8x16_t) -> u32 {
    unsafe {
        let is_digit = vcltq_u8(vsubq_u8(v, vdupq_n_u8(b'0')), vdupq_n_u8(10));
        let lower = vorrq_u8(v, vdupq_n_u8(0x20));
        let is_alpha = vcltq_u8(vsubq_u8(lower, vdupq_n_u8(b'a')), vdupq_n_u8(26));
        let is_under = vceqq_u8(v, vdupq_n_u8(b'_'));
        neon_movemask(vorrq_u8(vorrq_u8(is_digit, is_alpha), is_under))
    }
}

#[inline]
pub fn scan_ascii_words_until_tag_or_utf8(
    bytes: &[u8],
    i: &mut usize,
    word_count: &mut u64,
    in_word: &mut bool,
) {
    if *i + 16 <= bytes.len() {
        scan_ascii_words_simd(bytes, i, word_count, in_word);
        if *i < bytes.len() && (bytes[*i] == b'<' || bytes[*i] >= 0x80) {
            return;
        }
    }
    let n = bytes.len();
    while *i < n {
        let b = bytes[*i];
        if b == b'<' || b >= 0x80 {
            return;
        }
        if b.is_ascii_alphanumeric() || b == b'_' {
            if !*in_word {
                *word_count += 1;
                *in_word = true;
            }
        } else {
            *in_word = false;
        }
        *i += 1;
    }
}

#[inline(never)]
fn scan_ascii_words_simd(
    bytes: &[u8],
    i: &mut usize,
    word_count: &mut u64,
    in_word: &mut bool,
) {
    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        let n = bytes.len();
        let lt = u8x16_splat(b'<');
        let ptr = bytes.as_ptr();
        while *i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(*i) as *const v128) };
            let lt_mask = u8x16_bitmask(u8x16_eq(v, lt)) as u32;
            let non_ascii_mask = i8x16_bitmask(v) as u32;
            let stop_mask = lt_mask | non_ascii_mask;
            if stop_mask == 0 {
                let word_mask = ascii_word_bitmask(v);
                let prev = (word_mask << 1) | (*in_word as u32);
                *word_count += (word_mask & !prev & 0xffff).count_ones() as u64;
                *in_word = (word_mask >> 15) != 0;
                *i += 16;
                continue;
            }
            let stop_idx = stop_mask.trailing_zeros() as usize;
            if stop_idx > 0 {
                let word_mask = ascii_word_bitmask(v) & ((1u32 << stop_idx) - 1);
                let prev = (word_mask << 1) | (*in_word as u32);
                *word_count += (word_mask & !prev).count_ones() as u64;
                *in_word = ((word_mask >> (stop_idx - 1)) & 1) != 0;
                *i += stop_idx;
            }
            return;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let n = bytes.len();
        let lt = _mm_set1_epi8(b'<' as i8);
        let ptr = bytes.as_ptr();
        while *i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(*i) as *const __m128i);
            let lt_mask = _mm_movemask_epi8(_mm_cmpeq_epi8(v, lt)) as u32;
            let non_ascii_mask = _mm_movemask_epi8(v) as u32;
            let stop_mask = lt_mask | non_ascii_mask;
            if stop_mask == 0 {
                let word_mask = ascii_word_bitmask_sse2(v);
                let prev = (word_mask << 1) | (*in_word as u32);
                *word_count += (word_mask & !prev & 0xffff).count_ones() as u64;
                *in_word = (word_mask >> 15) != 0;
                *i += 16;
                continue;
            }
            let stop_idx = stop_mask.trailing_zeros() as usize;
            if stop_idx > 0 {
                let word_mask = ascii_word_bitmask_sse2(v) & ((1u32 << stop_idx) - 1);
                let prev = (word_mask << 1) | (*in_word as u32);
                *word_count += (word_mask & !prev).count_ones() as u64;
                *in_word = ((word_mask >> (stop_idx - 1)) & 1) != 0;
                *i += stop_idx;
            }
            return;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        let n = bytes.len();
        let lt = vdupq_n_u8(b'<');
        let ptr = bytes.as_ptr();
        while *i + 16 <= n {
            let v = vld1q_u8(ptr.add(*i));
            let lt_mask = neon_movemask(vceqq_u8(v, lt));
            let non_ascii_mask = neon_movemask(v);
            let stop_mask = lt_mask | non_ascii_mask;
            if stop_mask == 0 {
                let word_mask = ascii_word_bitmask_neon(v);
                let prev = (word_mask << 1) | (*in_word as u32);
                *word_count += (word_mask & !prev & 0xffff).count_ones() as u64;
                *in_word = (word_mask >> 15) != 0;
                *i += 16;
                continue;
            }
            let stop_idx = stop_mask.trailing_zeros() as usize;
            if stop_idx > 0 {
                let word_mask = ascii_word_bitmask_neon(v) & ((1u32 << stop_idx) - 1);
                let prev = (word_mask << 1) | (*in_word as u32);
                *word_count += (word_mask & !prev).count_ones() as u64;
                *in_word = ((word_mask >> (stop_idx - 1)) & 1) != 0;
                *i += stop_idx;
            }
            return;
        }
    }

    #[cfg(not(any(
        all(target_arch = "wasm32", target_feature = "simd128"),
        all(target_arch = "x86_64", target_feature = "sse2"),
        all(target_arch = "aarch64", target_feature = "neon"),
    )))]
    {
        let _ = (bytes, i, word_count, in_word);
    }
}

// =================================================================================================
// 13. NEW: find_md_inline_special (exact 12-byte Markdown inline trigger set, ZERO false positives!)
// Set: `\n` (0x0A), `!` (0x21), `&` (0x26), `*` (0x2A), `<` (0x3C), `=` (0x3D),
//      `[` (0x5B), `\` (0x5C), `^` (0x5E), `_` (0x5F), `` ` `` (0x60), `~` (0x7E)

#[inline]
fn is_md_inline_special_byte(b: u8) -> bool {
    matches!(
        b,
        b'\n' | b'!' | b'&' | b'*' | b'<' | b'=' | b'[' | b'\\' | b'^' | b'_' | b'`' | b'~'
    )
}

#[inline]
pub fn find_md_inline_special(haystack: &[u8]) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            if is_md_inline_special_byte(haystack[i]) {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_md_inline_special_simd(haystack)
}

#[inline(never)]
fn find_md_inline_special_simd(haystack: &[u8]) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        // Exact 2-table nibble LUT (unique bit per high nibble -> 0 false positives):
        //   hi=0 (0x01): lo=A (\n)
        //   hi=2 (0x02): lo in {1 (!), 6 (&), A (*)}
        //   hi=3 (0x04): lo in {C (<), D (=)}
        //   hi=5 (0x08): lo in {B ([), C (\), E (^), F (_)}
        //   hi=6 (0x10): lo=0 (`)
        //   hi=7 (0x20): lo=E (~)
        const HI_LUT: v128 = u8x16(
            0x01, 0, 0x02, 0x04, 0, 0x08, 0x10, 0x20, 0, 0, 0, 0, 0, 0, 0, 0,
        );
        const LO_LUT: v128 = u8x16(
            0x10, 0x02, 0, 0, 0, 0, 0x02, 0, 0, 0, 0x03, 0x08, 0x0C, 0x04, 0x28, 0x08,
        );
        let mask_0f = u8x16_splat(0x0f);
        let zero = u8x16_splat(0);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let lo = v128_and(v, mask_0f);
            let hi = u8x16_shr(v, 4);
            let hit = v128_and(i8x16_swizzle(LO_LUT, lo), i8x16_swizzle(HI_LUT, hi));
            let m = u8x16_bitmask(i8x16_ne(hit, zero));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        // Group contiguous pairs with 1-op range checks (`<`..=`=`, `[`..=`\`, `^`..=`_`, `` ` ``):
        // Note: `^` (0x5E), `_` (0x5F), `` ` `` (0x60) are 3 contiguous bytes!
        let v_lf = _mm_set1_epi8(b'\n' as i8);
        let v_bang = _mm_set1_epi8(b'!' as i8);
        let v_amp = _mm_set1_epi8(b'&' as i8);
        let v_star = _mm_set1_epi8(b'*' as i8);
        let v_tilde = _mm_set1_epi8(b'~' as i8);
        let v_lt = _mm_set1_epi8(b'<' as i8);
        let v_lbrk = _mm_set1_epi8(b'[' as i8);
        let v_caret = _mm_set1_epi8(b'^' as i8);
        let c1 = _mm_set1_epi8(1);
        let c2 = _mm_set1_epi8(2);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let s1 = _mm_or_si128(_mm_cmpeq_epi8(v, v_lf), _mm_cmpeq_epi8(v, v_bang));
            let s2 = _mm_or_si128(_mm_cmpeq_epi8(v, v_amp), _mm_cmpeq_epi8(v, v_star));
            let s3 = _mm_cmpeq_epi8(v, v_tilde);
            let d_lt = _mm_sub_epi8(v, v_lt);
            let r_lt = _mm_cmpeq_epi8(_mm_min_epu8(d_lt, c1), d_lt); // '<', '='
            let d_lb = _mm_sub_epi8(v, v_lbrk);
            let r_lb = _mm_cmpeq_epi8(_mm_min_epu8(d_lb, c1), d_lb); // '[', '\\'
            let d_ca = _mm_sub_epi8(v, v_caret);
            let r_ca = _mm_cmpeq_epi8(_mm_min_epu8(d_ca, c2), d_ca); // '^', '_', '`'
            let hit = _mm_or_si128(
                _mm_or_si128(_mm_or_si128(s1, s2), s3),
                _mm_or_si128(_mm_or_si128(r_lt, r_lb), r_ca),
            );
            let m = _mm_movemask_epi8(hit) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        const HI: [u8; 16] = [
            0x01, 0, 0x02, 0x04, 0, 0x08, 0x10, 0x20, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        const LO: [u8; 16] = [
            0x10, 0x02, 0, 0, 0, 0, 0x02, 0, 0, 0, 0x03, 0x08, 0x0C, 0x04, 0x28, 0x08,
        ];
        let hi_lut = vld1q_u8(HI.as_ptr());
        let lo_lut = vld1q_u8(LO.as_ptr());
        let mask_0f = vdupq_n_u8(0x0f);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let hit = vandq_u8(
                vqtbl1q_u8(lo_lut, vandq_u8(v, mask_0f)),
                vqtbl1q_u8(hi_lut, vshrq_n_u8(v, 4)),
            );
            if neon_any_nonzero(hit) {
                let mask = vtstq_u8(hit, hit);
                return Some(i + neon_movemask(mask).trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    while i < n {
        if is_md_inline_special_byte(haystack[i]) {
            return Some(i);
        }
        i += 1;
    }
    None
}

// =================================================================================================
// 14. NEW: find_linkify_trigger (':', '@', '/')

#[inline]
pub fn find_linkify_trigger(haystack: &[u8]) -> Option<usize> {
    find_byte3(haystack, b':', b'@', b'/')
}

// =================================================================================================
// 15. NEW: find_url_attr_special ('&', '"', '<', '>', ' ', or >= 0x80)

#[inline]
fn is_url_attr_special_byte(b: u8) -> bool {
    b >= 0x80 || matches!(b, b'&' | b'"' | b'<' | b'>' | b' ')
}

#[inline]
pub fn find_url_attr_special(haystack: &[u8]) -> Option<usize> {
    if haystack.len() < 16 {
        let mut i = 0;
        while i < haystack.len() {
            if is_url_attr_special_byte(haystack[i]) {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    find_url_attr_special_simd(haystack)
}

#[inline(never)]
fn find_url_attr_special_simd(haystack: &[u8]) -> Option<usize> {
    let n = haystack.len();
    let mut i = 0usize;

    #[cfg(all(target_arch = "wasm32", target_feature = "simd128"))]
    {
        // hi=2 (0x01): lo in {0 (' '), 2 ('"'), 6 ('&')}
        // hi=3 (0x02): lo in {C ('<'), E ('>')}
        // plus bit 7 of `v` catches all `>= 0x80` directly!
        const HI_LUT: v128 = u8x16(0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0);
        const LO_LUT: v128 = u8x16(1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 2, 0);
        let mask_0f = u8x16_splat(0x0f);
        let zero = u8x16_splat(0);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = unsafe { v128_load(ptr.add(i) as *const v128) };
            let lo = v128_and(v, mask_0f);
            let hi = u8x16_shr(v, 4);
            let hit = v128_and(i8x16_swizzle(LO_LUT, lo), i8x16_swizzle(HI_LUT, hi));
            let m = u8x16_bitmask(v128_or(i8x16_ne(hit, zero), v));
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    unsafe {
        let amp = _mm_set1_epi8(b'&' as i8);
        let quot = _mm_set1_epi8(b'"' as i8);
        let lt = _mm_set1_epi8(b'<' as i8);
        let gt = _mm_set1_epi8(b'>' as i8);
        let sp = _mm_set1_epi8(b' ' as i8);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = _mm_loadu_si128(ptr.add(i) as *const __m128i);
            let h1 = _mm_or_si128(_mm_cmpeq_epi8(v, amp), _mm_cmpeq_epi8(v, quot));
            let h2 = _mm_or_si128(_mm_cmpeq_epi8(v, lt), _mm_cmpeq_epi8(v, gt));
            let hit = _mm_or_si128(_mm_or_si128(h1, h2), _mm_or_si128(_mm_cmpeq_epi8(v, sp), v));
            let m = _mm_movemask_epi8(hit) as u32;
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    #[cfg(all(target_arch = "aarch64", target_feature = "neon"))]
    unsafe {
        const HI: [u8; 16] = [0, 0, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        const LO: [u8; 16] = [1, 0, 1, 0, 0, 0, 1, 0, 0, 0, 0, 0, 2, 0, 2, 0];
        let hi_lut = vld1q_u8(HI.as_ptr());
        let lo_lut = vld1q_u8(LO.as_ptr());
        let mask_0f = vdupq_n_u8(0x0f);
        let ptr = haystack.as_ptr();
        while i + 16 <= n {
            let v = vld1q_u8(ptr.add(i));
            let hit = vandq_u8(
                vqtbl1q_u8(lo_lut, vandq_u8(v, mask_0f)),
                vqtbl1q_u8(hi_lut, vshrq_n_u8(v, 4)),
            );
            let mask = vorrq_u8(vtstq_u8(hit, hit), v);
            let m = neon_movemask(mask);
            if m != 0 {
                return Some(i + m.trailing_zeros() as usize);
            }
            i += 16;
        }
    }

    while i < n {
        if is_url_attr_special_byte(haystack[i]) {
            return Some(i);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_find_primitives_boundaries() {
        let lens = [0, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65];
        for len in lens {
            let buf = vec![b'a'; len];
            assert_eq!(find_byte(&buf, b'<'), None);
            assert_eq!(find_byte2(&buf, b'<', b'&'), None);
            assert_eq!(find_byte3(&buf, b'<', b'&', b'>'), None);
            assert_eq!(find_byte4(&buf, b'<', b'&', b'>', b'"'), None);
            assert_eq!(find_escape_expression(&buf), None);
            assert_eq!(find_json_str_special(&buf), None);
            assert_eq!(find_plaintext_break(&buf), None);
            assert_eq!(find_md_inline_special(&buf), None);
            assert_eq!(find_linkify_trigger(&buf), None);
            assert_eq!(find_url_attr_special(&buf), None);
            assert_eq!(count_utf8_chars(&buf), len);
            if len > 0 {
                for pos in [0, len / 2, len - 1] {
                    let mut b2 = buf.clone();
                    b2[pos] = b'&';
                    assert_eq!(find_byte(&b2, b'&'), Some(pos));
                    assert_eq!(find_escape_expression(&b2), Some(pos));
                    assert_eq!(find_plaintext_break(&b2), Some(pos));
                    assert_eq!(find_md_inline_special(&b2), Some(pos));
                    assert_eq!(find_url_attr_special(&b2), Some(pos));
                }
            }
        }

        // Exhaustive 256-byte exactness test for all new & existing classifiers!
        for byte in 0u8..=255u8 {
            let mut v = vec![b'a'; 32];
            v[17] = byte;
            let expected_md = matches!(
                byte,
                b'\n' | b'!' | b'&' | b'*' | b'<' | b'=' | b'[' | b'\\' | b'^' | b'_' | b'`' | b'~'
            );
            assert_eq!(
                find_md_inline_special(&v),
                if expected_md { Some(17) } else { None },
                "md_inline_special mismatch for byte 0x{byte:02x}"
            );
            let expected_url = byte >= 0x80 || matches!(byte, b'&' | b'"' | b'<' | b'>' | b' ');
            assert_eq!(
                find_url_attr_special(&v),
                if expected_url { Some(17) } else { None },
                "url_attr_special mismatch for byte 0x{byte:02x}"
            );
            let expected_esc = matches!(byte, b'&' | b'<' | b'>' | b'"' | b'\'' | b'`' | b'=');
            assert_eq!(
                find_escape_expression(&v),
                if expected_esc { Some(17) } else { None },
                "escape_expression mismatch for byte 0x{byte:02x}"
            );
            let expected_json = byte == b'"' || byte == b'\\' || byte < 0x20;
            assert_eq!(
                find_json_str_special(&v),
                if expected_json { Some(17) } else { None },
                "json_str_special mismatch for byte 0x{byte:02x}"
            );
        }
    }

    #[test]
    fn test_count_utf8_chars_multibyte() {
        let s = "Hello 🚀✨ 日本語 кириллица Βήτα!".repeat(300);
        assert_eq!(count_utf8_chars(s.as_bytes()), s.chars().count());
    }

    #[test]
    fn test_ws_and_word_scanners_boundaries() {
        for len in [0, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65] {
            let ws = vec![b' '; len];
            assert_eq!(skip_json_ws(&ws, 0), len);
            assert_eq!(find_ascii_non_ws_or_non_ascii(&ws), None);
            assert_eq!(
                find_ascii_ws_or_non_ascii(&ws),
                if len > 0 { Some(0) } else { None }
            );

            let word = vec![b'x'; len];
            let mut i = 0;
            let mut wc = 0;
            let mut in_w = false;
            scan_ascii_words_until_tag_or_utf8(&word, &mut i, &mut wc, &mut in_w);
            assert_eq!(i, len);
            assert_eq!(wc, if len > 0 { 1 } else { 0 });
            assert_eq!(in_w, len > 0);
        }
        let s = b"0123456789abcde  fg";
        assert_eq!(advance_plaintext_verbatim(s, 0), 15);
        let s2 = b"0123456789abcdef\ng";
        assert_eq!(advance_plaintext_verbatim(s2, 0), 16);
    }

    #[test]
    fn test_csv_simd_scanners_and_utf16_count() {
        let s = "Hello 🚀✨ 日本語 кириллица Βήτα!".repeat(250);
        let expected_utf16: usize = s.chars().map(char::len_utf16).sum();
        assert_eq!(count_utf16_units(s.as_bytes()), expected_utf16);
        assert_eq!(count_utf16_units(b"0123456789abcdef0123456789abcdef"), 32);
        assert_eq!(
            count_utf16_units("0123456789abcde🚀0123456789abcde✨".as_bytes()),
            33
        );

        let mut chunk = [b'a'; 64];
        chunk[0] = b'"';
        chunk[15] = b',';
        chunk[16] = b'\r';
        chunk[31] = b'\n';
        chunk[48] = 0xc3;
        chunk[63] = b'"';
        let masks = scan_csv_chunk64(&chunk);
        assert_eq!(masks.quotes, (1u64 << 0) | (1u64 << 63));
        assert_eq!(masks.delims, (1u64 << 15) | (1u64 << 16) | (1u64 << 31));
        assert_eq!(masks.non_ascii, 1u64 << 48);
    }

    #[test]
    #[ignore]
    fn bench_simd_scanners() {
        use std::hint::black_box;
        use std::time::Instant;

        let unit = "Spooky runs Ghost 6.80 at edge speed with zero deps, \"quoted\", <tag> &amp; 日本語🚀\n";
        let buf: Vec<u8> = unit.as_bytes().iter().copied().cycle().take(16 * 1024).collect();
        let plain: Vec<u8> = b"abcdefghijklmnopqrstuvwxyz0123456789_ABCDEFGHIJKLMNOPQRSTUVWXYZ "
            .iter()
            .copied()
            .cycle()
            .take(16 * 1024)
            .collect();
        let mut plain_end = plain.clone();
        plain_end[16 * 1024 - 1] = b'<';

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
            eprintln!("[bench:spooky-simd] {name:<28} {ns:9.1} ns/op  ({mbs:8.1} MB/s)");
        }

        run("find_byte (16KiB)", plain_end.len(), 20_000, || {
            find_byte(black_box(&plain_end), b'<').unwrap_or(0)
        });
        run("find_byte4 (16KiB)", plain_end.len(), 20_000, || {
            find_byte4(black_box(&plain_end), b'&', b'<', b'>', b'"').unwrap_or(0)
        });
        run("find_json_str_special", plain_end.len(), 20_000, || {
            find_json_str_special(black_box(&plain_end)).unwrap_or(0)
        });
        run("count_utf8_chars (16KiB)", buf.len(), 10_000, || {
            count_utf8_chars(black_box(&buf))
        });
        run("count_utf16_units (16KiB)", buf.len(), 10_000, || {
            count_utf16_units(black_box(&buf))
        });
        run("scan_csv_chunk64 (16KiB)", buf.len(), 10_000, || {
            let mut acc = 0u64;
            for chunk in black_box(&buf).chunks_exact(64) {
                let m = scan_csv_chunk64(chunk.try_into().unwrap());
                acc ^= m.quotes ^ m.delims ^ m.non_ascii;
            }
            acc as usize
        });
        run("scan_ascii_words (16KiB)", plain.len(), 20_000, || {
            let mut idx = 0usize;
            let mut in_word = false;
            let mut words = 0u64;
            scan_ascii_words_until_tag_or_utf8(black_box(&plain), &mut idx, &mut words, &mut in_word);
            words as usize
        });
    }
}
