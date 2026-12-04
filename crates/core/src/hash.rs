//! SHA-256 whose intermediate state can be persisted and resumed.
//!
//! The transfer engine hashes the original bytes as they stream through.
//! After a crash we resume from the last confirmed segment boundary, so we
//! must restore the hash state at that boundary instead of re-reading the
//! whole file. `sha2` exposes its audited compression function
//! (`sha2::block_api::compress256`); we keep the chaining state, the
//! partial block and the message length ourselves, which is exactly the
//! information needed to continue a Merkle–Damgård hash.

use serde::{Deserialize, Serialize};

const IV: [u32; 8] = [
    0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResumableSha256 {
    state: [u32; 8],
    block: [u8; 64],
    block_len: usize,
    total_len: u64,
}

/// Serializable snapshot, stored in checkpoints.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sha256State {
    pub state: [u32; 8],
    /// Hex of the pending partial block (< 64 bytes).
    pub pending_hex: String,
    pub total_len: u64,
}

#[derive(Debug, thiserror::Error)]
#[error("corrupt SHA-256 checkpoint state")]
pub struct CorruptHashState;

impl Default for ResumableSha256 {
    fn default() -> Self {
        Self::new()
    }
}

impl ResumableSha256 {
    pub fn new() -> Self {
        Self {
            state: IV,
            block: [0; 64],
            block_len: 0,
            total_len: 0,
        }
    }

    /// Bytes hashed so far.
    pub fn len(&self) -> u64 {
        self.total_len
    }

    pub fn is_empty(&self) -> bool {
        self.total_len == 0
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.block_len > 0 {
            let take = (64 - self.block_len).min(data.len());
            self.block[self.block_len..self.block_len + take].copy_from_slice(&data[..take]);
            self.block_len += take;
            data = &data[take..];
            if self.block_len < 64 {
                return;
            }
            sha2::block_api::compress256(&mut self.state, std::slice::from_ref(&self.block));
            self.block_len = 0;
        }
        let (blocks, rest) = data.as_chunks::<64>();
        if !blocks.is_empty() {
            sha2::block_api::compress256(&mut self.state, blocks);
        }
        self.block[..rest.len()].copy_from_slice(rest);
        self.block_len = rest.len();
    }

    pub fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        let mut pad = [0u8; 128];
        pad[0] = 0x80;
        let pad_len = if self.block_len < 56 {
            56 - self.block_len
        } else {
            120 - self.block_len
        };
        self.update(&pad[..pad_len]);
        self.update(&bit_len.to_be_bytes());
        debug_assert_eq!(self.block_len, 0);
        let mut out = [0u8; 32];
        for (chunk, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(self.state) {
            chunk.copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    pub fn finalize_hex(self) -> String {
        data_encoding::HEXLOWER.encode(&self.finalize())
    }

    pub fn snapshot(&self) -> Sha256State {
        Sha256State {
            state: self.state,
            pending_hex: data_encoding::HEXLOWER.encode(&self.block[..self.block_len]),
            total_len: self.total_len,
        }
    }

    pub fn restore(s: &Sha256State) -> Result<Self, CorruptHashState> {
        let pending = data_encoding::HEXLOWER
            .decode(s.pending_hex.as_bytes())
            .map_err(|_| CorruptHashState)?;
        if pending.len() >= 64 || (s.total_len % 64) as usize != pending.len() {
            return Err(CorruptHashState);
        }
        let mut block = [0u8; 64];
        block[..pending.len()].copy_from_slice(&pending);
        Ok(Self {
            state: s.state,
            block,
            block_len: pending.len(),
            total_len: s.total_len,
        })
    }
}

/// Size of each sample window (64 KiB) for fast pre-upload binary deduplication.
pub const SAMPLE_WINDOW: u64 = 64 * 1024;

/// Non-overlapping, strictly ascending byte ranges `[start, end)` used to
/// compute a file's [`SampleHasher`] fingerprint without heap allocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SampleRanges {
    ranges: [(u64, u64); 3],
    len: usize,
}

impl SampleRanges {
    pub fn as_slice(&self) -> &[(u64, u64)] {
        &self.ranges[..self.len]
    }
}

/// Returns the 0, 1 or 3 non-overlapping byte ranges hashed for `file_size`.
///
/// * `file_size == 0` → empty.
/// * `file_size <= 3 * SAMPLE_WINDOW` (≤ 192 KiB) → `[0, file_size)`.
/// * larger files → head 64 KiB, center 64 KiB, tail 64 KiB.
pub fn sample_ranges(file_size: u64) -> SampleRanges {
    if file_size == 0 {
        return SampleRanges {
            ranges: [(0, 0); 3],
            len: 0,
        };
    }
    if file_size <= 3 * SAMPLE_WINDOW {
        return SampleRanges {
            ranges: [(0, file_size), (0, 0), (0, 0)],
            len: 1,
        };
    }
    let mid_start = (file_size - SAMPLE_WINDOW) / 2;
    SampleRanges {
        ranges: [
            (0, SAMPLE_WINDOW),
            (mid_start, mid_start + SAMPLE_WINDOW),
            (file_size - SAMPLE_WINDOW, file_size),
        ],
        len: 3,
    }
}

/// Zero-allocation streaming fingerprint over `(file_size, head, mid, tail)`.
///
/// Designed for the transfer hot path: chunks outside the 3 sample windows
/// return after two integer comparisons without touching the SHA-256 state.
/// Produces the exact same digest whether fed sequentially while streaming a
/// full file or fed 3 HTTP `Range` slices in order.
#[derive(Clone)]
pub struct SampleHasher {
    hasher: sha2::Sha256,
    ranges: SampleRanges,
    idx: usize,
    cursor: u64,
    broken: bool,
}

impl SampleHasher {
    pub fn new(file_size: u64) -> Self {
        use sha2::Digest;
        let mut hasher = sha2::Sha256::new();
        hasher.update(b"reborn-sample-v1\0");
        hasher.update(file_size.to_le_bytes());
        let ranges = sample_ranges(file_size);
        let cursor = ranges.as_slice().first().map_or(0, |r| r.0);
        Self {
            hasher,
            ranges,
            idx: 0,
            cursor,
            broken: false,
        }
    }

    /// Feeds bytes starting at `offset` in the original (unobfuscated) file.
    #[inline]
    pub fn update(&mut self, offset: u64, data: &[u8]) {
        use sha2::Digest;
        if self.idx >= self.ranges.len || data.is_empty() {
            return;
        }
        let chunk_end = offset.saturating_add(data.len() as u64);
        if chunk_end <= self.ranges.ranges[self.idx].0 {
            return;
        }
        while self.idx < self.ranges.len {
            let (w_start, w_end) = self.ranges.ranges[self.idx];
            if chunk_end <= w_start {
                break;
            }
            let expected = self.cursor.max(w_start);
            if offset > expected {
                // Gap in coverage of a required sample window.
                self.broken = true;
                self.idx = self.ranges.len;
                return;
            }
            if chunk_end > expected {
                let take_start = (expected - offset) as usize;
                let take_end = (chunk_end.min(w_end) - offset) as usize;
                self.hasher.update(&data[take_start..take_end]);
                self.cursor = chunk_end.min(w_end);
                if self.cursor == w_end {
                    self.idx += 1;
                    if self.idx < self.ranges.len {
                        self.cursor = self.ranges.ranges[self.idx].0;
                    }
                    continue;
                }
            }
            break;
        }
    }

    /// Returns the lowercase hex SHA-256 sample digest if every required
    /// window was fed completely and without gaps; `None` otherwise.
    pub fn finalize_hex(self) -> Option<String> {
        use sha2::Digest;
        if self.broken || self.idx != self.ranges.len {
            return None;
        }
        Some(data_encoding::HEXLOWER.encode(&self.hasher.finalize()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::Digest;

    #[test]
    fn matches_reference_for_many_lengths_and_chunkings() {
        let data: Vec<u8> = (0..5000u32)
            .map(|i| (i.wrapping_mul(2654435761) >> 13) as u8)
            .collect();
        for len in [0usize, 1, 55, 56, 63, 64, 65, 119, 120, 128, 1000, 4999] {
            let expected = sha2::Sha256::digest(&data[..len]);
            for chunk in [1usize, 7, 64, 100, 5000] {
                let mut h = ResumableSha256::new();
                for c in data[..len].chunks(chunk) {
                    h.update(c);
                }
                assert_eq!(
                    h.finalize().as_slice(),
                    expected.as_slice(),
                    "len={len} chunk={chunk}"
                );
            }
        }
    }

    #[test]
    fn snapshot_restore_continues_identically() {
        let data: Vec<u8> = (0..10_000u32).map(|i| (i % 253) as u8).collect();
        let expected = sha2::Sha256::digest(&data);
        for cut in [0usize, 1, 63, 64, 777, 9_999] {
            let mut h = ResumableSha256::new();
            h.update(&data[..cut]);
            let json = serde_json::to_string(&h.snapshot()).unwrap();
            let snap: Sha256State = serde_json::from_str(&json).unwrap();
            let mut r = ResumableSha256::restore(&snap).unwrap();
            r.update(&data[cut..]);
            assert_eq!(r.finalize().as_slice(), expected.as_slice(), "cut={cut}");
        }
    }

    #[test]
    fn rejects_corrupt_snapshot() {
        let mut s = ResumableSha256::new().snapshot();
        s.total_len = 5; // pending should then hold 5 bytes
        assert!(ResumableSha256::restore(&s).is_err());
    }

    #[test]
    fn sample_hasher_streaming_matches_range_reads() {
        let w = SAMPLE_WINDOW as usize;
        for len in [0usize, 1, 100, 3 * w, 3 * w + 1, 5 * w + 12345] {
            let data: Vec<u8> = (0..len)
                .map(|i| ((i as u64).wrapping_mul(2654435761) >> 24) as u8)
                .collect();
            // Range-based computation (head, mid, tail only).
            let mut range_h = SampleHasher::new(len as u64);
            let ranges = sample_ranges(len as u64);
            for &(s, e) in ranges.as_slice() {
                range_h.update(s, &data[s as usize..e as usize]);
            }
            let expected = range_h.finalize_hex().expect("range hash");

            // Streaming computation with various arbitrary chunk sizes.
            for chunk_size in [13_337usize, 65_536, 100_000, 750_000] {
                let mut stream_h = SampleHasher::new(len as u64);
                let mut off = 0usize;
                while off < data.len() {
                    let end = (off + chunk_size).min(data.len());
                    stream_h.update(off as u64, &data[off..end]);
                    off = end;
                }
                assert_eq!(
                    stream_h.finalize_hex(),
                    Some(expected.clone()),
                    "len={len} chunk={chunk_size}"
                );
            }
        }
    }

    #[test]
    fn sample_hasher_returns_none_on_gap_or_truncation() {
        let len = (4 * SAMPLE_WINDOW) as usize;
        let data = vec![0xABu8; len];
        let mut truncated = SampleHasher::new(len as u64);
        truncated.update(0, &data[..len - 1]);
        assert!(truncated.finalize_hex().is_none());

        let mut gapped = SampleHasher::new(len as u64);
        gapped.update(10, &data[10..]);
        assert!(gapped.finalize_hex().is_none());
    }
}
