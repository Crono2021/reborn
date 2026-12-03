//! PAR 2.0 binary packet formatting and exponential volume splitting.
//!
//! Volumes are emitted as chains of [`Bytes`] chunks: recovery data is
//! never copied into a contiguous buffer (the recovery blocks computed by the
//! encoder become packet bodies as-is) and the critical packets are shared
//! between every volume, so serializing a recovery set needs no RAM beyond
//! the recovery data itself.
//!
//! The file layout mirrors `par2cmdline` 0.8.1 byte-for-byte in structure
//! (critical packets interleaved between recovery packets, one Creator packet
//! at the end of every file, same creator string and volume naming), so the
//! uploads do not carry a tool-specific fingerprint (D36).

use crate::md5::Md5;
use bytes::{Bytes, BytesMut};

const MAGIC: [u8; 8] = *b"PAR2\0PKT";
const TYPE_MAIN: [u8; 16] = *b"PAR 2.0\0Main\0\0\0\0";
const TYPE_FILE_DESC: [u8; 16] = *b"PAR 2.0\0FileDesc";
const TYPE_IFSC: [u8; 16] = *b"PAR 2.0\0IFSC\0\0\0\0";
const TYPE_RECV_SLIC: [u8; 16] = *b"PAR 2.0\0RecvSlic";
const TYPE_CREATOR: [u8; 16] = *b"PAR 2.0\0Creator\0";
/// Same creator string as the most common PAR2 tool (`par2cmdline` 0.8.1),
/// so the packet does not single out reborn uploads (D36).
const CREATOR_ID: &[u8] = b"Created by par2cmdline version 0.8.1.";
/// Size of a `RecvSlic` packet header plus its 4-byte exponent.
pub const RECOVERY_HEADER_LEN: usize = 64 + 4;

/// One serialized PAR2 file ready to be posted to Usenet (or written to disk).
#[derive(Debug, Clone)]
pub struct Par2Volume {
    /// Published filename, e.g. `<id>.par2` or `<id>.vol0+1.par2`.
    pub file_name: String,
    /// Serialized PAR 2.0 bytes as a chain of zero-copy chunks.
    pub chunks: Vec<Bytes>,
    /// Number of recovery slices carried by this volume (`0` for the index file).
    pub recovery_slices: usize,
}

impl Par2Volume {
    /// Total serialized size in bytes.
    pub fn len(&self) -> u64 {
        self.chunks.iter().map(|c| c.len() as u64).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.chunks.iter().all(Bytes::is_empty)
    }

    /// Concatenates the chunks (tests and on-disk export only: it copies).
    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len() as usize);
        for c in &self.chunks {
            out.extend_from_slice(c);
        }
        out
    }
}

/// Complete metadata for a single protected input file.
pub struct ProtectedFile {
    pub file_name: String,
    pub file_length: u64,
    pub hash_16k: [u8; 16],
    pub hash_full: [u8; 16],
    pub slice_checksums: Vec<([u8; 16], u32)>,
}

/// One recovery slice: its data as a chain of blocks and, if already
/// computed in parallel by the encoder, its packet hash.
pub struct RecoverySlice {
    pub blocks: Vec<Bytes>,
    /// MD5 of `recovery_set_id || "PAR 2.0\0RecvSlic" || exponent || data`.
    pub packet_hash: Option<[u8; 16]>,
}

impl RecoverySlice {
    pub fn from_vec(data: Vec<u8>) -> Self {
        Self {
            blocks: vec![Bytes::from(data)],
            packet_hash: None,
        }
    }
}

/// Derives the base stem for `.par2` / `.volX+Y.par2` files from a file's
/// published name.
///
/// For single-file jobs (`<id>.mkv`), strips the plain extension so the PAR2
/// set is `<id>.par2` + `<id>.vol0+1.par2` (the usual Usenet naming
/// convention). For multi-file jobs (`<id>-1.mkv`, `<id>.part01.rar`), keeps
/// the full published name (`<publish_name>.par2`) so per-file PAR2 sets
/// never collide.
pub fn par2_base_name(publish_name: &str, file_count: usize) -> String {
    if file_count == 1
        && let Some((stem, ext)) = publish_name.rsplit_once('.')
        && !stem.is_empty()
        && !ext.is_empty()
        && ext.len() <= 8
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        return stem.to_string();
    }
    publish_name.to_string()
}

/// Computes the PAR 2.0 `file_id` = `MD5(hash_16k || file_length_le || unpadded_name)`.
pub fn compute_file_id(hash_16k: &[u8; 16], file_length: u64, file_name: &str) -> [u8; 16] {
    let mut h = Md5::new();
    h.update(hash_16k);
    h.update(&file_length.to_le_bytes());
    h.update(file_name.as_bytes());
    h.finalize()
}

/// Computes the `recovery_set_id` (MD5 of the Main packet body) for a
/// single-file recovery set.
pub fn compute_recovery_set_id(slice_size: u64, file: &ProtectedFile) -> [u8; 16] {
    Md5::digest(&main_body(slice_size, file))
}

fn main_body(slice_size: u64, file: &ProtectedFile) -> Vec<u8> {
    // slice_size (8) + file_count (4) + sorted file_ids (16 * 1).
    let file_id = compute_file_id(&file.hash_16k, file.file_length, &file.file_name);
    let mut body = Vec::with_capacity(28);
    body.extend_from_slice(&slice_size.to_le_bytes());
    body.extend_from_slice(&1u32.to_le_bytes());
    body.extend_from_slice(&file_id);
    body
}

/// Computes the packet hash of a `RecvSlic` packet over a chain of blocks.
pub fn recovery_packet_hash(
    recovery_set_id: &[u8; 16],
    exponent: u32,
    blocks: &[Bytes],
) -> [u8; 16] {
    let mut h = Md5::new();
    h.update(recovery_set_id);
    h.update(&TYPE_RECV_SLIC);
    h.update(&exponent.to_le_bytes());
    for b in blocks {
        h.update(b);
    }
    h.finalize()
}

/// Number of recovery slices per volume: 1, 2, 4, ... and the remainder in
/// the last one (`par2cmdline`'s default "variable" scheme).
pub fn volume_counts(total: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut left = total;
    let mut next = 1usize;
    while left > 0 {
        let c = next.min(left);
        out.push(c);
        left -= c;
        next = next.saturating_mul(2);
    }
    out
}

fn digits(mut v: usize) -> usize {
    let mut d = 1;
    while v >= 10 {
        v /= 10;
        d += 1;
    }
    d
}

/// Serializes the PAR 2.0 index file (`<base>.par2`) and exponential recovery
/// volumes (`<base>.vol0+1.par2`, `<base>.vol1+2.par2`, ...).
///
/// `recovery[e]` is the recovery slice with exponent `e`. Its blocks are
/// moved into the output without copying.
pub fn build_volumes(
    base_name: &str,
    slice_size: u64,
    file: &ProtectedFile,
    recovery: Vec<RecoverySlice>,
) -> Vec<Par2Volume> {
    debug_assert!(slice_size.is_multiple_of(4));
    let file_id = compute_file_id(&file.hash_16k, file.file_length, &file.file_name);
    let main = main_body(slice_size, file);
    let recovery_set_id = Md5::digest(&main);

    // FileDesc body: file_id (16) + hash_full (16) + hash_16k (16) + length (8) + pad4(name).
    let name_bytes = file.file_name.as_bytes();
    let padded_name_len = pad4(name_bytes.len());
    let mut fdesc_body = Vec::with_capacity(56 + padded_name_len);
    fdesc_body.extend_from_slice(&file_id);
    fdesc_body.extend_from_slice(&file.hash_full);
    fdesc_body.extend_from_slice(&file.hash_16k);
    fdesc_body.extend_from_slice(&file.file_length.to_le_bytes());
    fdesc_body.extend_from_slice(name_bytes);
    fdesc_body.resize(56 + padded_name_len, 0);

    // IFSC body: file_id (16) + (md5 (16) + crc32 (4)) * num_slices.
    let mut ifsc_body = Vec::with_capacity(16 + file.slice_checksums.len() * 20);
    ifsc_body.extend_from_slice(&file_id);
    for &(slice_md5, slice_crc) in &file.slice_checksums {
        ifsc_body.extend_from_slice(&slice_md5);
        ifsc_body.extend_from_slice(&slice_crc.to_le_bytes());
    }

    let mut creator_body = CREATOR_ID.to_vec();
    creator_body.resize(pad4(creator_body.len()), 0);

    // Critical packets in `par2cmdline` order, shared (refcounted) by every file.
    let critical = [
        packet(&recovery_set_id, &TYPE_MAIN, &main),
        packet(&recovery_set_id, &TYPE_FILE_DESC, &fdesc_body),
        packet(&recovery_set_id, &TYPE_IFSC, &ifsc_body),
    ];
    let creator = packet(&recovery_set_id, &TYPE_CREATOR, &creator_body);

    let mut volumes = Vec::new();
    let mut index_chunks: Vec<Bytes> = critical.to_vec();
    index_chunks.push(creator.clone());
    volumes.push(Par2Volume {
        file_name: format!("{base_name}.par2"),
        chunks: index_chunks,
        recovery_slices: 0,
    });

    let counts = volume_counts(recovery.len());
    if counts.is_empty() {
        return volumes;
    }
    // `par2cmdline` widths: digits of the total recovery slice count (first
    // exponent after the last volume) and of the highest volume slice count.
    let mut lows = Vec::with_capacity(counts.len());
    let mut acc = 0usize;
    for &c in &counts {
        lows.push(acc);
        acc += c;
    }
    let w_low = digits(acc);
    let w_count = digits(counts.iter().copied().max().unwrap());

    let mut iter = recovery.into_iter().enumerate();
    for (&start, &count) in lows.iter().zip(&counts) {
        // `par2cmdline`: bit_length(count) copies of each critical packet,
        // interleaved evenly between the recovery packets.
        let copies = (usize::BITS - count.leading_zeros()) as usize;
        let total = count + copies * critical.len();
        let mut chunks = Vec::new();
        let mut next_rec = 0usize;
        let mut next_crit = 0usize;
        for pos in 0..total {
            if next_rec < count && next_rec * total / count <= pos {
                let (exp, slice) = iter.next().expect("recovery slice count");
                let exp = exp as u32;
                let data_len: usize = slice.blocks.iter().map(Bytes::len).sum();
                debug_assert_eq!(data_len as u64, slice_size);
                let hash = slice
                    .packet_hash
                    .unwrap_or_else(|| recovery_packet_hash(&recovery_set_id, exp, &slice.blocks));
                let mut hdr = BytesMut::with_capacity(RECOVERY_HEADER_LEN);
                hdr.extend_from_slice(&MAGIC);
                hdr.extend_from_slice(&((RECOVERY_HEADER_LEN + data_len) as u64).to_le_bytes());
                hdr.extend_from_slice(&hash);
                hdr.extend_from_slice(&recovery_set_id);
                hdr.extend_from_slice(&TYPE_RECV_SLIC);
                hdr.extend_from_slice(&exp.to_le_bytes());
                chunks.push(hdr.freeze());
                chunks.extend(slice.blocks);
                next_rec += 1;
            } else {
                chunks.push(critical[next_crit % critical.len()].clone());
                next_crit += 1;
            }
        }
        chunks.push(creator.clone());
        volumes.push(Par2Volume {
            file_name: format!("{base_name}.vol{start:0w_low$}+{count:0w_count$}.par2"),
            chunks,
            recovery_slices: count,
        });
    }

    volumes
}

fn pad4(len: usize) -> usize {
    (len + 3) & !3
}

fn packet(recovery_set_id: &[u8; 16], pkt_type: &[u8; 16], body: &[u8]) -> Bytes {
    debug_assert!(body.len().is_multiple_of(4));
    let total_len = (64 + body.len()) as u64;
    let mut h = Md5::new();
    h.update(recovery_set_id);
    h.update(pkt_type);
    h.update(body);
    let pkt_hash = h.finalize();

    let mut out = Vec::with_capacity(64 + body.len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&total_len.to_le_bytes());
    out.extend_from_slice(&pkt_hash);
    out.extend_from_slice(recovery_set_id);
    out.extend_from_slice(pkt_type);
    out.extend_from_slice(body);
    Bytes::from(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file() -> ProtectedFile {
        ProtectedFile {
            file_name: "abc.mkv".into(),
            file_length: 16,
            hash_16k: [1; 16],
            hash_full: [2; 16],
            slice_checksums: vec![([3; 16], 4)],
        }
    }

    /// Packet type sequence of a serialized file, e.g. `["R0", "Main", ...]`.
    fn layout(v: &Par2Volume) -> Vec<String> {
        let d = v.to_vec();
        let mut p = 0;
        let mut out = vec![];
        while p < d.len() {
            assert_eq!(&d[p..p + 8], &MAGIC);
            let len = u64::from_le_bytes(d[p + 8..p + 16].try_into().unwrap()) as usize;
            let ty = &d[p + 48..p + 64];
            // Packet hash covers everything from the recovery set id on.
            assert_eq!(&d[p + 16..p + 32], &Md5::digest(&d[p + 32..p + len]));
            out.push(if ty == TYPE_RECV_SLIC {
                format!(
                    "R{}",
                    u32::from_le_bytes(d[p + 64..p + 68].try_into().unwrap())
                )
            } else {
                String::from_utf8_lossy(&ty[8..])
                    .trim_end_matches('\0')
                    .to_string()
            });
            p += len;
        }
        out
    }

    #[test]
    fn par2_base_name_convention() {
        assert_eq!(par2_base_name("abc123.mkv", 1), "abc123");
        assert_eq!(par2_base_name("abc123", 1), "abc123");
        assert_eq!(par2_base_name("abc123-1.mkv", 2), "abc123-1.mkv");
        assert_eq!(par2_base_name("abc123.part01.rar", 3), "abc123.part01.rar");
    }

    #[test]
    fn volume_naming_matches_par2cmdline() {
        let slices = |n| {
            (0..n)
                .map(|_| RecoverySlice::from_vec(vec![0; 16]))
                .collect()
        };
        let names = |n| -> Vec<String> {
            build_volumes("abc", 16, &file(), slices(n))
                .into_iter()
                .map(|v| v.file_name)
                .collect()
        };
        // Observed with `par2 create -r5` (par2cmdline 0.8.1): 8 blocks.
        assert_eq!(
            names(8),
            vec![
                "abc.par2",
                "abc.vol0+1.par2",
                "abc.vol1+2.par2",
                "abc.vol3+4.par2",
                "abc.vol7+1.par2",
            ]
        );
        assert_eq!(
            names(9).last().unwrap(),
            "abc.vol7+2.par2",
            "single-digit boundary below 10"
        );
        assert_eq!(
            names(10),
            vec![
                "abc.par2",
                "abc.vol00+1.par2",
                "abc.vol01+2.par2",
                "abc.vol03+4.par2",
                "abc.vol07+3.par2",
            ],
            "two-digit low width at count == 10 (matches par2cmdline 0.8.1)"
        );
        assert_eq!(
            names(75).last().unwrap(),
            "abc.vol63+12.par2",
            "two-digit widths"
        );
        assert_eq!(names(100)[1], "abc.vol000+01.par2");
        assert_eq!(names(100).last().unwrap(), "abc.vol063+37.par2");
        assert_eq!(names(187)[1], "abc.vol000+01.par2");
    }

    #[test]
    fn packet_layout_matches_par2cmdline() {
        let slices = (0..8)
            .map(|_| RecoverySlice::from_vec(vec![7; 16]))
            .collect();
        let vols = build_volumes("abc", 16, &file(), slices);
        let l: Vec<String> = vols.iter().map(|v| layout(v).join(" ")).collect();
        // Sequences observed in par2cmdline 0.8.1 output.
        assert_eq!(l[0], "Main FileDesc IFSC Creator");
        assert_eq!(l[1], "R0 Main FileDesc IFSC Creator");
        assert_eq!(l[2], "R1 Main FileDesc IFSC R2 Main FileDesc IFSC Creator");
        assert_eq!(
            l[3],
            "R3 Main FileDesc R4 IFSC Main R5 FileDesc IFSC R6 Main FileDesc IFSC Creator"
        );
        assert_eq!(l[4], "R7 Main FileDesc IFSC Creator");
        let creator = vols[0].chunks.last().unwrap();
        assert!(creator.windows(CREATOR_ID.len()).any(|w| w == CREATOR_ID));
    }

    #[test]
    fn recovery_blocks_are_not_copied() {
        let data = Bytes::from(vec![9u8; 16]);
        let ptr = data.as_ptr();
        let slice = RecoverySlice {
            blocks: vec![data],
            packet_hash: None,
        };
        let vols = build_volumes("abc", 16, &file(), vec![slice]);
        assert!(vols[1].chunks.iter().any(|c| c.as_ptr() == ptr));
    }
}
