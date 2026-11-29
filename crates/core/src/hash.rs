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
}
