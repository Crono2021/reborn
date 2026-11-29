//! Deterministic synthetic content. Byte `i` of a file depends only on
//! `(seed, i)`, so any range can be generated without generating the prefix,
//! and arbitrarily large files exist only as a formula.

use sha2::Digest;

fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E3779B97F4A7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58476D1CE4E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D049BB133111EB);
    z ^ (z >> 31)
}

/// Fills `buf` with the content at `[offset, offset + buf.len())`.
pub fn fill(seed: u64, offset: u64, buf: &mut [u8]) {
    let mut pos = offset;
    let mut i = 0;
    while i < buf.len() {
        let word = splitmix64(seed ^ (pos / 8).wrapping_mul(0xA24BAED4963EE407)).to_le_bytes();
        let start = (pos % 8) as usize;
        let n = (8 - start).min(buf.len() - i);
        buf[i..i + n].copy_from_slice(&word[start..start + n]);
        i += n;
        pos += n as u64;
    }
}

pub fn bytes(seed: u64, offset: u64, len: usize) -> Vec<u8> {
    let mut v = vec![0u8; len];
    fill(seed, offset, &mut v);
    v
}

/// SHA-256 (hex) of the whole synthetic file, computed in streaming fashion.
pub fn sha256_hex(seed: u64, size: u64) -> String {
    let mut h = sha2::Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut off = 0;
    while off < size {
        let n = ((size - off) as usize).min(buf.len());
        fill(seed, off, &mut buf[..n]);
        h.update(&buf[..n]);
        off += n as u64;
    }
    data_encoding::HEXLOWER.encode(&h.finalize())
}

/// CRC32 of each `segment_size` chunk of the synthetic file, in order.
pub fn segment_crcs(seed: u64, size: u64, segment_size: usize) -> Vec<u32> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; segment_size];
    let mut off = 0;
    while off < size {
        let n = ((size - off) as usize).min(segment_size);
        fill(seed, off, &mut buf[..n]);
        out.push(crc32fast::hash(&buf[..n]));
        off += n as u64;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_access_is_consistent() {
        let all = bytes(7, 0, 10_000);
        for (off, len) in [(0, 1), (3, 17), (8, 8), (9_990, 10), (4_097, 1_000)] {
            assert_eq!(bytes(7, off as u64, len), all[off..off + len]);
        }
        assert_ne!(bytes(7, 0, 64), bytes(8, 0, 64));
    }
}
