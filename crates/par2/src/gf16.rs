//! High-speed $GF(2^{16})$ Reed-Solomon arithmetic for PAR 2.0
//! (primitive polynomial `0x1100B`).
//!
//! Dispatches at runtime to the fastest available SIMD LH-shuffle kernel:
//! * `x86_64` AVX2 (`vpshufb`, 64 bytes/iter)
//! * `x86_64` SSSE3 (`pshufb`, 32 bytes/iter)
//! * `aarch64` NEON (`vqtbl1q_u8`, 32 bytes/iter)
//! * Portable safe Rust split-table fallback (8 bytes/iter)
//!
//! Plus a pure-XOR fast path for `factor == 1` (recovery slice exponent 0).

use std::sync::OnceLock;

const POLY: u32 = 0x1_100B;
/// Maximum number of input slices allowed by PAR 2.0 (`phi(65535) = 32768`).
pub const MAX_INPUT_SLICES: usize = 32_768;

struct Tables {
    antilog: Box<[u16; 65_536]>,
    input_exponents: Box<[u16; MAX_INPUT_SLICES]>,
}

static TABLES: OnceLock<Tables> = OnceLock::new();

fn tables() -> &'static Tables {
    TABLES.get_or_init(|| {
        let mut antilog = Box::new([0u16; 65_536]);
        let mut v: u32 = 1;
        for i in 0..65_535 {
            antilog[i] = v as u16;
            v <<= 1;
            if v & 0x1_0000 != 0 {
                v ^= POLY;
            }
        }
        antilog[65_535] = 1;

        let mut input_exponents = Box::new([0u16; MAX_INPUT_SLICES]);
        let mut idx = 0usize;
        for n in 1u32..65_535 {
            if n % 3 != 0 && n % 5 != 0 && n % 17 != 0 && n % 257 != 0 {
                input_exponents[idx] = n as u16;
                idx += 1;
            }
        }
        debug_assert_eq!(idx, MAX_INPUT_SLICES);

        Tables {
            antilog,
            input_exponents,
        }
    })
}

/// Returns the PAR 2.0 Vandermonde factor `(base[slice_idx])^recovery_exp`
/// in $GF(2^{16})$.
#[inline]
pub fn factor(slice_idx: usize, recovery_exp: u32) -> u16 {
    let t = tables();
    let base_exp = t.input_exponents[slice_idx] as u64;
    let exp = (base_exp * recovery_exp as u64) % 65_535;
    t.antilog[exp as usize]
}

/// Multiplies two elements of $GF(2^{16})$ modulo `0x1100B`.
#[inline]
pub fn gf_mul(mut a: u16, mut b: u16) -> u16 {
    let mut r = 0u16;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        let carry = a & 0x8000 != 0;
        a <<= 1;
        if carry {
            a ^= POLY as u16;
        }
        b >>= 1;
    }
    r
}

/// Precomputed multiply-accumulate tables for one constant `factor`.
///
/// Building the SIMD nibble tables costs ~50 ns; the encoder builds one
/// `MulTable` per (input slice, recovery slice) pair and reuses it across
/// every tile of that slice instead of rebuilding it per call.
#[derive(Clone)]
pub struct MulTable {
    factor: u16,
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    simd: SimdTables,
}

impl MulTable {
    pub fn new(factor: u16) -> Self {
        Self {
            factor,
            #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
            simd: SimdTables::new(factor),
        }
    }

    pub fn factor(&self) -> u16 {
        self.factor
    }
}

/// Computes `dst[i] ^= factor * src[i]` over 16-bit little-endian words in
/// $GF(2^{16})$.
///
/// `dst.len()` must be even and `>= src.len()` (if `src.len()` is odd, the
/// trailing byte is implicitly paired with a `0x00` high byte, matching
/// PAR 2.0 zero-padding of the final input slice).
pub fn mul_add(dst: &mut [u8], src: &[u8], factor: u16) {
    if factor == 0 || src.is_empty() {
        return;
    }
    mul_add_table(dst, src, &MulTable::new(factor));
}

/// [`mul_add`] with precomputed tables (hot path of the encoder).
pub fn mul_add_table(dst: &mut [u8], src: &[u8], tbl: &MulTable) {
    assert!(
        dst.len().is_multiple_of(2) && dst.len() >= src.len(),
        "mul_add: dst must be even-sized and cover src"
    );
    let factor = tbl.factor;
    if factor == 0 || src.is_empty() {
        return;
    }
    if factor == 1 {
        xor_add(dst, src);
        return;
    }

    let even_len = src.len() & !1;
    #[allow(unused_mut)]
    let mut processed = 0usize;

    #[cfg(target_arch = "x86_64")]
    {
        if even_len >= 64 && is_x86_feature_detected!("avx2") {
            let n = even_len & !63;
            // SAFETY: AVX2 availability verified above; both slices have
            // exactly `n` bytes, a multiple of 64.
            unsafe { mul_add_avx2(&mut dst[..n], &src[..n], &tbl.simd) };
            processed = n;
        }
        let rest = even_len - processed;
        if rest >= 32 && is_x86_feature_detected!("ssse3") {
            let n = rest & !31;
            let (d, s) = (
                &mut dst[processed..processed + n],
                &src[processed..processed + n],
            );
            // SAFETY: SSSE3 availability verified above; both slices have
            // exactly `n` bytes, a multiple of 32.
            unsafe { mul_add_ssse3(d, s, &tbl.simd) };
            processed += n;
        }
    }

    #[cfg(target_arch = "aarch64")]
    {
        if even_len >= 32 && std::arch::is_aarch64_feature_detected!("neon") {
            let n = even_len & !31;
            // SAFETY: NEON availability verified above; both slices have
            // exactly `n` bytes, a multiple of 32.
            unsafe { mul_add_neon(&mut dst[..n], &src[..n], &tbl.simd) };
            processed = n;
        }
    }

    if processed < src.len() {
        mul_add_scalar(&mut dst[processed..], &src[processed..], factor);
    }
}

/// Fast pure-XOR path (`factor == 1`). LLVM auto-vectorizes the `u64` loop.
#[inline]
pub fn xor_add(dst: &mut [u8], src: &[u8]) {
    let n = src.len();
    let mut i = 0;
    while i + 8 <= n {
        let a = u64::from_ne_bytes(dst[i..i + 8].try_into().unwrap());
        let b = u64::from_ne_bytes(src[i..i + 8].try_into().unwrap());
        dst[i..i + 8].copy_from_slice(&(a ^ b).to_ne_bytes());
        i += 8;
    }
    while i < n {
        dst[i] ^= src[i];
        i += 1;
    }
}

/// Portable safe-Rust 8-bit split-table $GF(2^{16})$ multiply-accumulate.
pub fn mul_add_scalar(dst: &mut [u8], src: &[u8], factor: u16) {
    let (tab_lo, tab_hi) = split_tables_8bit(factor);
    let even_len = src.len() & !1;
    let mut i = 0;
    while i + 8 <= even_len {
        for off in [0usize, 2, 4, 6] {
            let lo = src[i + off] as usize;
            let hi = src[i + off + 1] as usize;
            let prod = tab_lo[lo] ^ tab_hi[hi];
            let p = prod.to_le_bytes();
            dst[i + off] ^= p[0];
            dst[i + off + 1] ^= p[1];
        }
        i += 8;
    }
    while i + 2 <= even_len {
        let prod = tab_lo[src[i] as usize] ^ tab_hi[src[i + 1] as usize];
        let p = prod.to_le_bytes();
        dst[i] ^= p[0];
        dst[i + 1] ^= p[1];
        i += 2;
    }
    if even_len < src.len() {
        // Odd final byte paired with implicit 0x00 high byte.
        let prod = tab_lo[src[even_len] as usize];
        let p = prod.to_le_bytes();
        dst[even_len] ^= p[0];
        dst[even_len + 1] ^= p[1];
    }
}

/// Builds 2x256-entry lookup tables in ~80 ns using binary-tree basis expansion.
#[inline]
fn split_tables_8bit(factor: u16) -> ([u16; 256], [u16; 256]) {
    let mut basis = [0u16; 16];
    let mut v = factor;
    for b in &mut basis {
        *b = v;
        let carry = v & 0x8000 != 0;
        v <<= 1;
        if carry {
            v ^= POLY as u16;
        }
    }
    let mut lo = [0u16; 256];
    for (bit_idx, &bv) in basis[..8].iter().enumerate() {
        let step = 1usize << bit_idx;
        for i in 0..step {
            lo[i | step] = lo[i] ^ bv;
        }
    }
    let mut hi = [0u16; 256];
    for (bit_idx, &bv) in basis[8..16].iter().enumerate() {
        let step = 1usize << bit_idx;
        for i in 0..step {
            hi[i | step] = hi[i] ^ bv;
        }
    }
    (lo, hi)
}

/// 4-bit LH-shuffle lookup tables (4 nibble groups x 16 entries, split into
/// low and high output bytes for `pshufb`/`vpshufb`/`vqtbl1q_u8`).
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
#[derive(Clone)]
struct SimdTables {
    lo: [[u8; 16]; 4],
    hi: [[u8; 16]; 4],
}

#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
impl SimdTables {
    #[inline]
    fn new(factor: u16) -> Self {
        let mut basis = [0u16; 16];
        let mut v = factor;
        for b in &mut basis {
            *b = v;
            let carry = v & 0x8000 != 0;
            v <<= 1;
            if carry {
                v ^= POLY as u16;
            }
        }
        let mut lo = [[0u8; 16]; 4];
        let mut hi = [[0u8; 16]; 4];
        for g in 0..4 {
            let mut vals = [0u16; 16];
            for bit in 0..4 {
                let step = 1usize << bit;
                let bv = basis[g * 4 + bit];
                for i in 0..step {
                    vals[i | step] = vals[i] ^ bv;
                }
            }
            for i in 0..16 {
                lo[g][i] = (vals[i] & 0xFF) as u8;
                hi[g][i] = (vals[i] >> 8) as u8;
            }
        }
        Self { lo, hi }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn mul_add_avx2(dst: &mut [u8], src: &[u8], tbl: &SimdTables) {
    use std::arch::x86_64::*;

    debug_assert!(src.len() == dst.len() && src.len().is_multiple_of(64));
    // SAFETY: Caller guarantees `src.len() == dst.len()` is a multiple of 64
    // and AVX2 is supported on this CPU.
    unsafe {
        let lo0 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.lo[0].as_ptr().cast()));
        let lo1 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.lo[1].as_ptr().cast()));
        let lo2 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.lo[2].as_ptr().cast()));
        let lo3 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.lo[3].as_ptr().cast()));
        let hi0 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.hi[0].as_ptr().cast()));
        let hi1 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.hi[1].as_ptr().cast()));
        let hi2 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.hi[2].as_ptr().cast()));
        let hi3 = _mm256_broadcastsi128_si256(_mm_loadu_si128(tbl.hi[3].as_ptr().cast()));

        let mask_byte = _mm256_set1_epi16(0x00FF);
        let mask_nib = _mm256_set1_epi8(0x0F);

        let mut i = 0usize;
        let len = src.len();
        let sp = src.as_ptr();
        let dp = dst.as_mut_ptr();
        while i < len {
            let v0 = _mm256_loadu_si256(sp.add(i).cast());
            let v1 = _mm256_loadu_si256(sp.add(i + 32).cast());

            let lo = _mm256_packus_epi16(
                _mm256_and_si256(v0, mask_byte),
                _mm256_and_si256(v1, mask_byte),
            );
            let hi = _mm256_packus_epi16(_mm256_srli_epi16::<8>(v0), _mm256_srli_epi16::<8>(v1));

            let n0 = _mm256_and_si256(lo, mask_nib);
            let n1 = _mm256_and_si256(_mm256_srli_epi16::<4>(lo), mask_nib);
            let n2 = _mm256_and_si256(hi, mask_nib);
            let n3 = _mm256_and_si256(_mm256_srli_epi16::<4>(hi), mask_nib);

            let r_lo = _mm256_xor_si256(
                _mm256_xor_si256(_mm256_shuffle_epi8(lo0, n0), _mm256_shuffle_epi8(lo1, n1)),
                _mm256_xor_si256(_mm256_shuffle_epi8(lo2, n2), _mm256_shuffle_epi8(lo3, n3)),
            );
            let r_hi = _mm256_xor_si256(
                _mm256_xor_si256(_mm256_shuffle_epi8(hi0, n0), _mm256_shuffle_epi8(hi1, n1)),
                _mm256_xor_si256(_mm256_shuffle_epi8(hi2, n2), _mm256_shuffle_epi8(hi3, n3)),
            );

            let out0 = _mm256_unpacklo_epi8(r_lo, r_hi);
            let out1 = _mm256_unpackhi_epi8(r_lo, r_hi);

            let d0 = _mm256_loadu_si256(dp.add(i).cast());
            let d1 = _mm256_loadu_si256(dp.add(i + 32).cast());
            _mm256_storeu_si256(dp.add(i).cast(), _mm256_xor_si256(d0, out0));
            _mm256_storeu_si256(dp.add(i + 32).cast(), _mm256_xor_si256(d1, out1));
            i += 64;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "ssse3")]
unsafe fn mul_add_ssse3(dst: &mut [u8], src: &[u8], tbl: &SimdTables) {
    use std::arch::x86_64::*;

    debug_assert!(src.len() == dst.len() && src.len().is_multiple_of(32));
    // SAFETY: Caller guarantees `src.len() == dst.len()` is a multiple of 32
    // and SSSE3 is supported on this CPU.
    unsafe {
        let lo0 = _mm_loadu_si128(tbl.lo[0].as_ptr().cast());
        let lo1 = _mm_loadu_si128(tbl.lo[1].as_ptr().cast());
        let lo2 = _mm_loadu_si128(tbl.lo[2].as_ptr().cast());
        let lo3 = _mm_loadu_si128(tbl.lo[3].as_ptr().cast());
        let hi0 = _mm_loadu_si128(tbl.hi[0].as_ptr().cast());
        let hi1 = _mm_loadu_si128(tbl.hi[1].as_ptr().cast());
        let hi2 = _mm_loadu_si128(tbl.hi[2].as_ptr().cast());
        let hi3 = _mm_loadu_si128(tbl.hi[3].as_ptr().cast());

        let mask_byte = _mm_set1_epi16(0x00FF);
        let mask_nib = _mm_set1_epi8(0x0F);

        let mut i = 0usize;
        let len = src.len();
        let sp = src.as_ptr();
        let dp = dst.as_mut_ptr();
        while i < len {
            let v0 = _mm_loadu_si128(sp.add(i).cast());
            let v1 = _mm_loadu_si128(sp.add(i + 16).cast());

            let lo = _mm_packus_epi16(_mm_and_si128(v0, mask_byte), _mm_and_si128(v1, mask_byte));
            let hi = _mm_packus_epi16(_mm_srli_epi16::<8>(v0), _mm_srli_epi16::<8>(v1));

            let n0 = _mm_and_si128(lo, mask_nib);
            let n1 = _mm_and_si128(_mm_srli_epi16::<4>(lo), mask_nib);
            let n2 = _mm_and_si128(hi, mask_nib);
            let n3 = _mm_and_si128(_mm_srli_epi16::<4>(hi), mask_nib);

            let r_lo = _mm_xor_si128(
                _mm_xor_si128(_mm_shuffle_epi8(lo0, n0), _mm_shuffle_epi8(lo1, n1)),
                _mm_xor_si128(_mm_shuffle_epi8(lo2, n2), _mm_shuffle_epi8(lo3, n3)),
            );
            let r_hi = _mm_xor_si128(
                _mm_xor_si128(_mm_shuffle_epi8(hi0, n0), _mm_shuffle_epi8(hi1, n1)),
                _mm_xor_si128(_mm_shuffle_epi8(hi2, n2), _mm_shuffle_epi8(hi3, n3)),
            );

            let out0 = _mm_unpacklo_epi8(r_lo, r_hi);
            let out1 = _mm_unpackhi_epi8(r_lo, r_hi);

            let d0 = _mm_loadu_si128(dp.add(i).cast());
            let d1 = _mm_loadu_si128(dp.add(i + 16).cast());
            _mm_storeu_si128(dp.add(i).cast(), _mm_xor_si128(d0, out0));
            _mm_storeu_si128(dp.add(i + 16).cast(), _mm_xor_si128(d1, out1));
            i += 32;
        }
    }
}

#[cfg(target_arch = "aarch64")]
#[target_feature(enable = "neon")]
unsafe fn mul_add_neon(dst: &mut [u8], src: &[u8], tbl: &SimdTables) {
    use std::arch::aarch64::*;

    debug_assert!(src.len() == dst.len() && src.len().is_multiple_of(32));
    // SAFETY: Caller guarantees `src.len() == dst.len()` is a multiple of 32
    // and NEON is available on aarch64.
    unsafe {
        let lo0 = vld1q_u8(tbl.lo[0].as_ptr());
        let lo1 = vld1q_u8(tbl.lo[1].as_ptr());
        let lo2 = vld1q_u8(tbl.lo[2].as_ptr());
        let lo3 = vld1q_u8(tbl.lo[3].as_ptr());
        let hi0 = vld1q_u8(tbl.hi[0].as_ptr());
        let hi1 = vld1q_u8(tbl.hi[1].as_ptr());
        let hi2 = vld1q_u8(tbl.hi[2].as_ptr());
        let hi3 = vld1q_u8(tbl.hi[3].as_ptr());
        let mask_nib = vdupq_n_u8(0x0F);

        let mut i = 0usize;
        let len = src.len();
        let sp = src.as_ptr();
        let dp = dst.as_mut_ptr();
        while i < len {
            let pair = vld2q_u8(sp.add(i));
            let lo = pair.0;
            let hi = pair.1;

            let n0 = vandq_u8(lo, mask_nib);
            let n1 = vshrq_n_u8::<4>(lo);
            let n2 = vandq_u8(hi, mask_nib);
            let n3 = vshrq_n_u8::<4>(hi);

            let r_lo = veorq_u8(
                veorq_u8(vqtbl1q_u8(lo0, n0), vqtbl1q_u8(lo1, n1)),
                veorq_u8(vqtbl1q_u8(lo2, n2), vqtbl1q_u8(lo3, n3)),
            );
            let r_hi = veorq_u8(
                veorq_u8(vqtbl1q_u8(hi0, n0), vqtbl1q_u8(hi1, n1)),
                veorq_u8(vqtbl1q_u8(hi2, n2), vqtbl1q_u8(hi3, n3)),
            );

            let dpair = vld2q_u8(dp.add(i));
            let out = uint8x16x2_t(veorq_u8(dpair.0, r_lo), veorq_u8(dpair.1, r_hi));
            vst2q_u8(dp.add(i), out);
            i += 32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn par2_vandermonde_factors_match_spec() {
        // First valid input exponents: 1, 2, 4, 7, 8, ...
        assert_eq!(factor(0, 0), 1);
        assert_eq!(factor(1, 0), 1);
        assert_eq!(factor(0, 1), 2); // 2^1
        assert_eq!(factor(1, 1), 4); // 2^2
        assert_eq!(factor(2, 1), 16); // 2^4
        assert_eq!(factor(3, 1), 128); // 2^7
        assert_eq!(factor(0, 2), 4); // (2^1)^2
        assert_eq!(factor(1, 2), 16); // (2^2)^2
    }

    #[test]
    fn simd_matches_scalar_reference_across_factors_and_lengths() {
        let mut src = vec![0u8; 4097];
        for (i, b) in src.iter_mut().enumerate() {
            *b = ((i.wrapping_mul(131) ^ (i >> 3)) & 0xFF) as u8;
        }
        let factors = [0u16, 1, 2, 3, 0x1234, 0x8001, 0xABCD, 0xFFFF];
        let lengths = [0usize, 1, 2, 15, 31, 32, 33, 63, 64, 65, 191, 4096, 4097];

        for &f in &factors {
            for &len in &lengths {
                let dst_len = (len + 1) & !1;
                let init: Vec<u8> = (0..dst_len)
                    .map(|i| (i.wrapping_mul(37) & 0xFF) as u8)
                    .collect();
                let mut expected = init.clone();
                let mut actual = init;

                if f != 0 && len > 0 {
                    // Direct word-by-word reference using gf_mul.
                    let even = len & !1;
                    for i in (0..even).step_by(2) {
                        let w = u16::from_le_bytes([src[i], src[i + 1]]);
                        let p = gf_mul(w, f).to_le_bytes();
                        expected[i] ^= p[0];
                        expected[i + 1] ^= p[1];
                    }
                    if even < len {
                        let w = u16::from_le_bytes([src[even], 0]);
                        let p = gf_mul(w, f).to_le_bytes();
                        expected[even] ^= p[0];
                        expected[even + 1] ^= p[1];
                    }
                }

                mul_add(&mut actual, &src[..len], f);
                assert_eq!(actual, expected, "mismatch for factor={f:#06x}, len={len}");
            }
        }
    }

    fn reference(dst: &mut [u8], src: &[u8], f: u16) {
        for i in (0..src.len() & !1).step_by(2) {
            let w = u16::from_le_bytes([src[i], src[i + 1]]);
            let p = gf_mul(w, f).to_le_bytes();
            dst[i] ^= p[0];
            dst[i + 1] ^= p[1];
        }
    }

    /// Exercises every SIMD kernel available on this CPU directly (the
    /// dispatcher alone would only ever pick the fastest one).
    #[test]
    fn every_available_kernel_matches_reference() {
        let src: Vec<u8> = (0..4096usize)
            .map(|i| (i.wrapping_mul(197) ^ (i >> 4)) as u8)
            .collect();
        for f in [2u16, 3, 0x1234, 0x8001, 0xFFFF] {
            let tbl = MulTable::new(f);
            let mut expected = vec![0x5Au8; src.len()];
            reference(&mut expected, &src, f);
            let check = |name: &str, run: &dyn Fn(&mut [u8])| {
                let mut got = vec![0x5Au8; src.len()];
                run(&mut got);
                assert_eq!(got, expected, "{name} kernel, factor={f:#06x}");
            };
            check("scalar", &|d| mul_add_scalar(d, &src, f));
            check("dispatch", &|d| mul_add_table(d, &src, &tbl));
            #[cfg(target_arch = "x86_64")]
            {
                if is_x86_feature_detected!("avx2") {
                    // SAFETY: feature checked; 4096 is a multiple of 64.
                    check("avx2", &|d| unsafe { mul_add_avx2(d, &src, &tbl.simd) });
                }
                if is_x86_feature_detected!("ssse3") {
                    // SAFETY: feature checked; 4096 is a multiple of 32.
                    check("ssse3", &|d| unsafe { mul_add_ssse3(d, &src, &tbl.simd) });
                }
            }
            #[cfg(target_arch = "aarch64")]
            {
                // SAFETY: NEON is mandatory on aarch64; 4096 is a multiple of 32.
                check("neon", &|d| unsafe { mul_add_neon(d, &src, &tbl.simd) });
            }
        }
    }
}
