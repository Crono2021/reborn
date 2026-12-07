//! Zero-disk streaming unpacker for single-volume and multi-volume RAR4 / RAR5
//! archives (`-m0` store, unencrypted or AES-encrypted) fetched from Usenet
//! NZB sources.
//!
//! Unlike raw split `.7z.001..NNN` volumes, each multi-volume `.rar` part
//! (`.part01.rar`..`.partNN.rar` or `.rar`/`.r00`..`.r99`, or obfuscated
//! random-name volumes) carries its own RAR signature and per-volume file
//! headers. [`RarArchive::open`] inspects only the small leading headers of
//! each volume (zero payload bytes fetched during resolution), reorders
//! obfuscated RAR5 volumes by embedded `volume_number`, validates passwords
//! up front, and exposes every regular file as a [`ByteSource`] supporting:
//!
//! * **O(1) RAM streaming** across arbitrarily many volumes with zero disk writes.
//! * **O(1) random-access seek (`open(offset)`) and bounded `open_range(start, end)`**
//!   for both unencrypted store and AES-256-CBC (RAR5) / AES-128-CBC (RAR4)
//!   encrypted store archives (including `-hp` encrypted headers in both RAR4 and RAR5).

use crate::sevenz::VolumeSlice;
use aes::cipher::{Block, BlockModeDecrypt, KeyIvInit};
use aes::{Aes128, Aes256};
use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{self, StreamExt};
use reborn_providers::{ByteSource, NameHints, OpenedStream, SourceError, Validators};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;

/// RAR4 magic signature (`Rar!\x1a\x07\x00`).
pub const RAR4_MAGIC: [u8; 7] = [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x00];
/// RAR5 magic signature (`Rar!\x1a\x07\x01\x00`).
pub const RAR5_MAGIC: [u8; 8] = [0x52, 0x61, 0x72, 0x21, 0x1A, 0x07, 0x01, 0x00];

/// Upper bound on RAR5 `kdf_count` (official RAR5 spec cap = 24; 1<<24 rounds).
const RAR5_MAX_KDF_COUNT: u8 = 24;
/// Maximum single RAR header bytes we accept to prevent malformed OOMs.
const MAX_HEADER_BYTES: usize = 2 * 1024 * 1024;
/// Header chunk prefetch window per volume inspection (covers 99.9% of headers
/// in a single bounded NNTP read without touching media payloads).
const INITIAL_HEADER_READ: usize = 64 * 1024;

/// True when leading bytes match either RAR4 or RAR5 magic.
pub fn is_rar_magic(head: &[u8]) -> bool {
    head.starts_with(&RAR5_MAGIC) || head.starts_with(&RAR4_MAGIC)
}

/// Parses a RAR volume filename into `(normalized_group_key, volume_order)`.
///
/// Supports:
/// * Modern naming: `Movie.part01.rar` -> `("movie", 1)`, `Movie.part100.rar` -> `("movie", 100)`.
/// * Classic naming: `Movie.rar` -> `("movie", 0)`, `Movie.r00` -> `("movie", 1)`,
///   `Movie.r01` -> `("movie", 2)`, ..., `Movie.r99` -> `("movie", 100)`,
///   `Movie.s00` -> `("movie", 101)`, ..., `Movie.z99` -> `("movie", 900)`.
///
/// Returns `None` for non-RAR filenames.
pub fn rar_volume_key(name: &str) -> Option<(String, u32)> {
    let lower = name.trim().to_ascii_lowercase();
    if let Some(stem) = lower.strip_suffix(".rar") {
        if let Some((base, part_str)) = stem.rsplit_once(".part")
            && !base.is_empty()
            && !part_str.is_empty()
            && part_str.bytes().all(|b| b.is_ascii_digit())
            && let Ok(num) = part_str.parse::<u32>()
            && num > 0
        {
            return Some((base.to_string(), num));
        }
        if !stem.is_empty() {
            return Some((stem.to_string(), 0));
        }
        return None;
    }
    let (base, ext) = lower.rsplit_once('.')?;
    if base.is_empty() || ext.len() != 3 {
        return None;
    }
    let b = ext.as_bytes();
    if (b'r'..=b'z').contains(&b[0]) && b[1].is_ascii_digit() && b[2].is_ascii_digit() {
        let letter_idx = u32::from(b[0] - b'r');
        let num = u32::from(b[1] - b'0') * 10 + u32::from(b[2] - b'0');
        return Some((base.to_string(), 1 + letter_idx * 100 + num));
    }
    None
}

/// True when `name` or leading magic bytes identify a RAR archive or volume.
pub fn is_rar_archive(name: &str, head_bytes: &[u8]) -> bool {
    is_rar_magic(head_bytes) || rar_volume_key(name).is_some()
}

/// One extracted regular file exposed by [`RarArchive`].
pub struct RarEntry {
    pub name: String,
    pub path: Vec<String>,
    pub size: u64,
    pub source: Arc<dyn ByteSource>,
}

/// Parsed single- or multi-volume RAR4/RAR5 archive exposing streamable
/// [`ByteSource`]s for its regular files.
pub struct RarArchive {
    pub entries: Vec<RarEntry>,
}

#[derive(Clone)]
enum SpanCipher {
    None,
    Aes256 { key: [u8; 32], iv: [u8; 16] },
    Aes128 { key: [u8; 16], iv: [u8; 16] },
}

#[derive(Clone)]
struct RarSpan {
    /// Cumulative offset in the concatenated packed/ciphertext stream of this file.
    packed_offset: u64,
    /// Packed/ciphertext bytes on wire inside `volumes[vol_idx]`.
    packed_len: u64,
    /// Index into `volumes`.
    vol_idx: usize,
    /// Byte offset inside `volumes[vol_idx]` where packed/ciphertext data begins.
    data_offset: u64,
}

impl RarArchive {
    /// Inspects the headers of `volumes` (reordering obfuscated RAR5 volumes by
    /// embedded `volume_number` when needed) and builds zero-disk streamable
    /// [`ByteSource`]s for every non-empty regular file.
    pub async fn open(
        volumes: Vec<VolumeSlice>,
        password: Option<&str>,
    ) -> Result<Self, SourceError> {
        if volumes.is_empty() {
            return Err(SourceError::Unsupported("empty RAR volume set".into()));
        }
        let first_head = read_volume_exact(&volumes[0], 0, 8.min(volumes[0].size as usize)).await?;
        if first_head.starts_with(&RAR5_MAGIC) {
            Self::open_rar5(volumes, password).await
        } else if first_head.starts_with(&RAR4_MAGIC) {
            Self::open_rar4(volumes, password).await
        } else {
            Err(SourceError::Unsupported(
                "not a valid RAR4/RAR5 archive".into(),
            ))
        }
    }

    async fn open_rar5(
        volumes: Vec<VolumeSlice>,
        password: Option<&str>,
    ) -> Result<Self, SourceError> {
        let mut parsed_vols = Vec::with_capacity(volumes.len());
        let mut kdf_cache: HashMap<(Vec<u8>, u8), Rar5DerivedKey> = HashMap::new();

        for (orig_idx, vol) in volumes.into_iter().enumerate() {
            let parsed = parse_rar5_volume(&vol, password, &mut kdf_cache).await?;
            parsed_vols.push((orig_idx, vol, parsed));
        }

        // If volumes carry RAR5 volume numbers (e.g. obfuscated filenames), sort
        // by `(vol_num, orig_idx)` so multi-volume spans stitch in exact order.
        if parsed_vols.len() > 1
            && parsed_vols
                .iter()
                .any(|(_, _, p)| p.volume_number.is_some())
        {
            parsed_vols.sort_by_key(|(orig, _, p)| (p.volume_number.unwrap_or(0), *orig));
        }

        let ordered_vols: Arc<Vec<VolumeSlice>> = Arc::new(
            parsed_vols
                .iter()
                .map(|(_, v, _)| VolumeSlice {
                    source: Arc::clone(&v.source),
                    nzb: v.nzb.clone(),
                    offset: 0,
                    size: v.size,
                    head_cache: v.head_cache.clone(),
                })
                .collect(),
        );

        let mut entries_acc: Vec<RarEntryBuilder> = Vec::new();
        for (vol_idx, (_, _, parsed)) in parsed_vols.into_iter().enumerate() {
            for fh in parsed.files {
                if fh.is_dir {
                    continue;
                }
                if fh.method != 0 {
                    return Err(SourceError::Unsupported(format!(
                        "compressed RAR5 entry '{}' (method {}) is not supported; only store (-m0) RAR archives can be streamed",
                        fh.raw_name, fh.method
                    )));
                }
                let cipher = match fh.encryption {
                    Some((key, iv)) => SpanCipher::Aes256 { key, iv },
                    None => SpanCipher::None,
                };
                if fh.split_before {
                    let prev = entries_acc.last_mut().ok_or_else(|| {
                        SourceError::Gone(format!(
                            "incomplete multi-volume RAR5 archive: '{}' starts mid-file (missing earlier volume)",
                            fh.raw_name
                        ))
                    })?;
                    if fh.data_size > 0 {
                        prev.spans.push(RarSpan {
                            packed_offset: prev.total_packed,
                            packed_len: fh.data_size,
                            vol_idx,
                            data_offset: fh.data_offset,
                        });
                        prev.total_packed += fh.data_size;
                    }
                    prev.expect_continuation = fh.split_after;
                } else {
                    if let Some(prev) = entries_acc.last()
                        && prev.expect_continuation
                    {
                        return Err(SourceError::Gone(format!(
                            "incomplete multi-volume RAR5 archive: '{}' truncated before next file",
                            prev.raw_name
                        )));
                    }
                    let mut spans = Vec::new();
                    if fh.data_size > 0 {
                        spans.push(RarSpan {
                            packed_offset: 0,
                            packed_len: fh.data_size,
                            vol_idx,
                            data_offset: fh.data_offset,
                        });
                    }
                    entries_acc.push(RarEntryBuilder {
                        raw_name: fh.raw_name,
                        declared_size: fh.unpacked_size,
                        total_packed: fh.data_size,
                        expect_continuation: fh.split_after,
                        cipher,
                        spans,
                    });
                }
            }
        }

        finalize_entries(entries_acc, ordered_vols)
    }

    async fn open_rar4(
        volumes: Vec<VolumeSlice>,
        password: Option<&str>,
    ) -> Result<Self, SourceError> {
        let ordered_vols = Arc::new(volumes);
        let mut entries_acc: Vec<RarEntryBuilder> = Vec::new();
        let mut kdf_cache = Rar4KdfCache::new();

        for (vol_idx, vol) in ordered_vols.iter().enumerate() {
            let parsed = parse_rar4_volume(vol, password, &mut kdf_cache).await?;
            for fh in parsed.files {
                if fh.is_dir {
                    continue;
                }
                if fh.method != 0x30 {
                    return Err(SourceError::Unsupported(format!(
                        "compressed RAR4 entry '{}' (method 0x{:02x}) is not supported; only store (-m0) RAR archives can be streamed",
                        fh.raw_name, fh.method
                    )));
                }
                let cipher = match fh.encryption {
                    Some((key, iv)) => SpanCipher::Aes128 { key, iv },
                    None => SpanCipher::None,
                };
                if fh.split_before {
                    let prev = entries_acc.last_mut().ok_or_else(|| {
                        SourceError::Gone(format!(
                            "incomplete multi-volume RAR4 archive: '{}' starts mid-file (missing earlier volume)",
                            fh.raw_name
                        ))
                    })?;
                    if fh.pack_size > 0 {
                        prev.spans.push(RarSpan {
                            packed_offset: prev.total_packed,
                            packed_len: fh.pack_size,
                            vol_idx,
                            data_offset: fh.data_offset,
                        });
                        prev.total_packed += fh.pack_size;
                    }
                    prev.expect_continuation = fh.split_after;
                } else {
                    if let Some(prev) = entries_acc.last()
                        && prev.expect_continuation
                    {
                        return Err(SourceError::Gone(format!(
                            "incomplete multi-volume RAR4 archive: '{}' truncated before next file",
                            prev.raw_name
                        )));
                    }
                    let mut spans = Vec::new();
                    if fh.pack_size > 0 {
                        spans.push(RarSpan {
                            packed_offset: 0,
                            packed_len: fh.pack_size,
                            vol_idx,
                            data_offset: fh.data_offset,
                        });
                    }
                    entries_acc.push(RarEntryBuilder {
                        raw_name: fh.raw_name,
                        declared_size: fh.unpacked_size,
                        total_packed: fh.pack_size,
                        expect_continuation: fh.split_after,
                        cipher,
                        spans,
                    });
                }
            }
        }

        finalize_entries(entries_acc, ordered_vols)
    }
}

struct RarEntryBuilder {
    raw_name: String,
    declared_size: u64,
    total_packed: u64,
    expect_continuation: bool,
    cipher: SpanCipher,
    spans: Vec<RarSpan>,
}

fn finalize_entries(
    builders: Vec<RarEntryBuilder>,
    volumes: Arc<Vec<VolumeSlice>>,
) -> Result<RarArchive, SourceError> {
    let mut entries = Vec::new();
    for b in builders {
        let required_packed = match b.cipher {
            SpanCipher::None => b.declared_size,
            SpanCipher::Aes256 { .. } | SpanCipher::Aes128 { .. } => {
                if b.declared_size == 0 {
                    0
                } else {
                    b.declared_size.div_ceil(16) * 16
                }
            }
        };
        if b.expect_continuation || b.total_packed < required_packed {
            return Err(SourceError::Gone(format!(
                "incomplete multi-volume RAR archive: '{}' has {} of {} required packed bytes (missing volume)",
                b.raw_name, b.total_packed, required_packed
            )));
        }
        if b.declared_size == 0 {
            continue;
        }
        let (path, name) = split_archive_path(&b.raw_name);
        if name.is_empty() {
            continue;
        }
        let source: Arc<dyn ByteSource> = Arc::new(RarEntrySource {
            name: name.clone(),
            size: b.declared_size,
            total_packed: b.total_packed,
            volumes: Arc::clone(&volumes),
            spans: Arc::new(b.spans),
            cipher: b.cipher,
        });
        entries.push(RarEntry {
            name,
            path,
            size: b.declared_size,
            source,
        });
    }
    if entries.is_empty() {
        return Err(SourceError::Unsupported(
            "RAR archive contains no extractable files".into(),
        ));
    }
    Ok(RarArchive { entries })
}

// ------------------------------------------------ Streaming ByteSource --

struct RarEntrySource {
    name: String,
    size: u64,
    total_packed: u64,
    volumes: Arc<Vec<VolumeSlice>>,
    spans: Arc<Vec<RarSpan>>,
    cipher: SpanCipher,
}

impl RarEntrySource {
    /// Reads an exact byte slice from the concatenated packed/ciphertext spans,
    /// seamlessly crossing volume boundaries (used for 16-byte CBC seek IVs).
    async fn read_packed_exact(&self, start: u64, len: usize) -> Result<Vec<u8>, SourceError> {
        let end = start
            .checked_add(len as u64)
            .ok_or_else(|| SourceError::Unexpected("RAR packed offset overflow".into()))?;
        if end > self.total_packed {
            return Err(SourceError::Changed);
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::with_capacity(len);
        let mut pos = start;
        let mut span_idx = self
            .spans
            .partition_point(|s| s.packed_offset.saturating_add(s.packed_len) <= pos);
        while out.len() < len {
            let span = self.spans.get(span_idx).ok_or(SourceError::Changed)?;
            let local_off = pos - span.packed_offset;
            let avail = span.packed_len.saturating_sub(local_off);
            let take = (len - out.len()).min(avail as usize);
            if take > 0 {
                let bytes = read_volume_exact(
                    &self.volumes[span.vol_idx],
                    span.data_offset + local_off,
                    take,
                )
                .await?;
                out.extend_from_slice(&bytes);
                pos += take as u64;
            }
            span_idx += 1;
        }
        Ok(out)
    }

    fn open_raw_span_slice(
        vol: &VolumeSlice,
        span: &RarSpan,
        local_start: u64,
        local_end: u64,
        bounded_range: bool,
    ) -> impl std::future::Future<
        Output = Result<
            futures::stream::BoxStream<'static, Result<Bytes, SourceError>>,
            SourceError,
        >,
    > {
        let vol_src = Arc::clone(&vol.source);
        let data_offset = span.data_offset;
        async move {
            let wanted = local_end.saturating_sub(local_start);
            if wanted == 0 {
                return Ok(stream::empty().boxed());
            }
            let abs_start = data_offset
                .checked_add(local_start)
                .ok_or_else(|| SourceError::Unexpected("RAR offset overflow".into()))?;
            let abs_end = abs_start
                .checked_add(wanted)
                .ok_or_else(|| SourceError::Unexpected("RAR end overflow".into()))?;
            let opened = if bounded_range {
                vol_src.open_range(abs_start, abs_end).await?
            } else {
                vol_src.open(abs_start).await?
            };
            let skip = abs_start.saturating_sub(opened.start_offset);
            Ok(take_bounded_stream(opened.stream, skip, wanted).boxed())
        }
    }

    /// Streams raw packed/ciphertext bytes `[packed_start..packed_end)` across
    /// all contributing volume spans as one seamless byte stream.
    async fn open_packed_range(
        &self,
        packed_start: u64,
        packed_end: u64,
        bounded_range: bool,
    ) -> Result<futures::stream::BoxStream<'static, Result<Bytes, SourceError>>, SourceError> {
        if packed_start >= packed_end {
            return Ok(stream::empty().boxed());
        }
        if packed_end > self.total_packed {
            return Err(SourceError::Changed);
        }
        let start_idx = self
            .spans
            .partition_point(|s| s.packed_offset.saturating_add(s.packed_len) <= packed_start);
        if start_idx >= self.spans.len() {
            return Err(SourceError::Changed);
        }
        let first_span = &self.spans[start_idx];
        let first_local_start = packed_start - first_span.packed_offset;
        let first_local_end = (packed_end - first_span.packed_offset).min(first_span.packed_len);
        let first_stream = Self::open_raw_span_slice(
            &self.volumes[first_span.vol_idx],
            first_span,
            first_local_start,
            first_local_end,
            bounded_range,
        )
        .await?;

        struct MultiSpanState {
            volumes: Arc<Vec<VolumeSlice>>,
            spans: Arc<Vec<RarSpan>>,
            span_idx: usize,
            packed_end: u64,
            bounded_range: bool,
            active: Option<futures::stream::BoxStream<'static, Result<Bytes, SourceError>>>,
        }

        let st = MultiSpanState {
            volumes: Arc::clone(&self.volumes),
            spans: Arc::clone(&self.spans),
            span_idx: start_idx,
            packed_end,
            bounded_range,
            active: Some(first_stream),
        };

        let raw_stream = stream::try_unfold(st, |mut st| async move {
            loop {
                if let Some(active) = st.active.as_mut() {
                    match active.next().await {
                        Some(Ok(chunk)) => return Ok(Some((chunk, st))),
                        Some(Err(e)) => return Err(e),
                        None => st.active = None,
                    }
                }
                st.span_idx += 1;
                if st.span_idx >= st.spans.len() {
                    return Ok(None);
                }
                let span = &st.spans[st.span_idx];
                if span.packed_offset >= st.packed_end {
                    return Ok(None);
                }
                let local_end = (st.packed_end - span.packed_offset).min(span.packed_len);
                if local_end == 0 {
                    continue;
                }
                let s = Self::open_raw_span_slice(
                    &st.volumes[span.vol_idx],
                    span,
                    0,
                    local_end,
                    st.bounded_range,
                )
                .await?;
                st.active = Some(s);
            }
        });

        Ok(raw_stream.boxed())
    }

    async fn open_internal(
        &self,
        start: u64,
        end: u64,
        bounded_range: bool,
    ) -> Result<OpenedStream, SourceError> {
        if start > self.size {
            return Err(SourceError::Unexpected(
                "RAR entry offset exceeds file size".into(),
            ));
        }
        let end = end.min(self.size);
        let validators = Validators {
            size: Some(self.size),
            ..Default::default()
        };
        let name_hints = NameHints {
            content_disposition: Some(self.name.clone()),
            ..Default::default()
        };
        let wanted = end.saturating_sub(start);
        if wanted == 0 {
            return Ok(OpenedStream {
                stream: stream::empty().boxed(),
                start_offset: start,
                validators,
                range_supported: true,
                name_hints,
            });
        }

        let out_stream = match &self.cipher {
            SpanCipher::None => self.open_packed_range(start, end, bounded_range).await?,
            SpanCipher::Aes256 { key, iv } => {
                let aligned = (start / 16) * 16;
                let skip_prefix = (start - aligned) as usize;
                let seek_iv: [u8; 16] = if aligned == 0 {
                    *iv
                } else {
                    self.read_packed_exact(aligned - 16, 16)
                        .await?
                        .try_into()
                        .map_err(|_| SourceError::Changed)?
                };
                let ct_end = end.div_ceil(16) * 16;
                let ct_stream = self
                    .open_packed_range(aligned, ct_end, bounded_range)
                    .await?;
                aes256_decrypt_stream(ct_stream, *key, seek_iv, skip_prefix, wanted).boxed()
            }
            SpanCipher::Aes128 { key, iv } => {
                let aligned = (start / 16) * 16;
                let skip_prefix = (start - aligned) as usize;
                let seek_iv: [u8; 16] = if aligned == 0 {
                    *iv
                } else {
                    self.read_packed_exact(aligned - 16, 16)
                        .await?
                        .try_into()
                        .map_err(|_| SourceError::Changed)?
                };
                let ct_end = end.div_ceil(16) * 16;
                let ct_stream = self
                    .open_packed_range(aligned, ct_end, bounded_range)
                    .await?;
                aes128_decrypt_stream(ct_stream, *key, seek_iv, skip_prefix, wanted).boxed()
            }
        };

        Ok(OpenedStream {
            stream: out_stream,
            start_offset: start,
            validators,
            range_supported: true,
            name_hints,
        })
    }
}

#[async_trait]
impl ByteSource for RarEntrySource {
    async fn open(&self, offset: u64) -> Result<OpenedStream, SourceError> {
        self.open_internal(offset, self.size, false).await
    }

    async fn open_range(&self, start: u64, end: u64) -> Result<OpenedStream, SourceError> {
        self.open_internal(start, end, true).await
    }
}

// -------------------------------------------------- Volume header I/O --

async fn read_volume_exact(
    vol: &VolumeSlice,
    start: u64,
    len: usize,
) -> Result<Vec<u8>, SourceError> {
    let end = start
        .checked_add(len as u64)
        .ok_or_else(|| SourceError::Unexpected("RAR header offset overflow".into()))?;
    if end > vol.size {
        return Err(SourceError::Unexpected(
            "RAR header read exceeds volume size".into(),
        ));
    }
    if len == 0 {
        return Ok(Vec::new());
    }
    if end <= vol.head_cache.len() as u64 {
        return Ok(vol.head_cache[start as usize..end as usize].to_vec());
    }
    if let Some(nzb) = &vol.nzb {
        let bytes = nzb.read_exact_range(start, end).await?;
        if bytes.len() != len {
            return Err(SourceError::Changed);
        }
        return Ok(bytes);
    }
    let opened = vol.source.open_range(start, end).await?;
    let mut skip = start.saturating_sub(opened.start_offset);
    let mut stream = opened.stream;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let Some(chunk) = stream.next().await else {
            return Err(SourceError::Changed);
        };
        let mut chunk = chunk?;
        if skip > 0 {
            let drop_n = (skip as usize).min(chunk.len());
            chunk = chunk.slice(drop_n..);
            skip -= drop_n as u64;
        }
        if chunk.is_empty() {
            continue;
        }
        let take = (len - out.len()).min(chunk.len());
        out.extend_from_slice(&chunk[..take]);
    }
    Ok(out)
}

/// Small cached reader over one RAR volume that minimizes NNTP roundtrips while
/// walking headers (reads 64 KiB header chunks on demand and skips payloads).
struct VolReader<'a> {
    vol: &'a VolumeSlice,
    buf_start: u64,
    buf: Vec<u8>,
}

impl<'a> VolReader<'a> {
    fn new(vol: &'a VolumeSlice) -> Self {
        Self {
            vol,
            buf_start: 0,
            buf: vol.head_cache.clone(),
        }
    }

    async fn read_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, SourceError> {
        let end = offset
            .checked_add(len as u64)
            .ok_or_else(|| SourceError::Unexpected("RAR offset overflow".into()))?;
        if end > self.vol.size {
            return Err(SourceError::Unexpected(
                "unexpected EOF in RAR header".into(),
            ));
        }
        if len == 0 {
            return Ok(Vec::new());
        }
        if offset >= self.buf_start && end <= self.buf_start + self.buf.len() as u64 {
            let from = (offset - self.buf_start) as usize;
            return Ok(self.buf[from..from + len].to_vec());
        }
        let fetch_len = len
            .max(INITIAL_HEADER_READ)
            .min((self.vol.size - offset) as usize);
        let fetched = read_volume_exact(self.vol, offset, fetch_len).await?;
        self.buf_start = offset;
        self.buf = fetched;
        Ok(self.buf[..len].to_vec())
    }
}

// ------------------------------------------------------------ RAR5 --

struct Rar5ParsedVolume {
    volume_number: Option<u64>,
    files: Vec<Rar5FileHeader>,
}

struct Rar5FileHeader {
    raw_name: String,
    is_dir: bool,
    unpacked_size: u64,
    method: u8,
    split_before: bool,
    split_after: bool,
    data_offset: u64,
    data_size: u64,
    encryption: Option<([u8; 32], [u8; 16])>,
}

#[derive(Clone)]
struct Rar5DerivedKey {
    key: [u8; 32],
    psw_check: [u8; 8],
    psw_check_csum: [u8; 4],
}

fn read_vint(buf: &[u8], pos: &mut usize) -> Result<u64, SourceError> {
    let mut val = 0u64;
    let mut shift = 0u32;
    for _ in 0..10 {
        let b = *buf
            .get(*pos)
            .ok_or_else(|| SourceError::Unexpected("truncated RAR5 vint".into()))?;
        *pos += 1;
        val |= u64::from(b & 0x7F) << shift;
        if b & 0x80 == 0 {
            return Ok(val);
        }
        shift += 7;
    }
    Err(SourceError::Unexpected("RAR5 vint overflow".into()))
}

fn read_le32(buf: &[u8], pos: &mut usize) -> Result<u32, SourceError> {
    if *pos + 4 > buf.len() {
        return Err(SourceError::Unexpected("truncated RAR5 u32".into()));
    }
    let v = u32::from_le_bytes(buf[*pos..*pos + 4].try_into().unwrap());
    *pos += 4;
    Ok(v)
}

async fn parse_rar5_volume(
    vol: &VolumeSlice,
    password: Option<&str>,
    kdf_cache: &mut HashMap<(Vec<u8>, u8), Rar5DerivedKey>,
) -> Result<Rar5ParsedVolume, SourceError> {
    let mut rd = VolReader::new(vol);
    let sig = rd.read_at(0, 8).await?;
    if sig != RAR5_MAGIC {
        return Err(SourceError::Unsupported("invalid RAR5 signature".into()));
    }

    let mut pos = 8u64;
    let mut hdr_key: Option<[u8; 32]> = None;
    let mut volume_number: Option<u64> = None;
    let mut files = Vec::new();

    for _ in 0..65_536 {
        if pos >= vol.size {
            break;
        }

        // Read either an encrypted header (16-byte IV + AES-256-CBC blocks) or
        // a plaintext header (`u32 head_crc` + `vint head_size` + body).
        let (hdr_bytes, next_pos) = if let Some(key) = &hdr_key {
            if pos + 32 > vol.size {
                break;
            }
            let iv_raw = rd.read_at(pos, 16).await?;
            let iv: [u8; 16] = iv_raw.try_into().unwrap();
            let first_ct = rd.read_at(pos + 16, 16).await?;
            let first_plain = aes256_decrypt_blocks(key, &iv, &first_ct);
            let expected_crc = u32::from_le_bytes(first_plain[0..4].try_into().unwrap());
            let mut cur = 4usize;
            let head_size = usize::try_from(read_vint(&first_plain, &mut cur)?).map_err(|_| {
                SourceError::Unexpected("RAR5 encrypted header size overflow".into())
            })?;
            if head_size == 0 || head_size > MAX_HEADER_BYTES {
                return Err(SourceError::Unsupported(
                    "invalid RAR5 encrypted header (wrong password or corrupt header)".into(),
                ));
            }
            let total_plain_len = cur + head_size;
            let total_ct_len = total_plain_len.div_ceil(16) * 16;
            let all_ct = rd.read_at(pos + 16, total_ct_len).await?;
            let all_plain = aes256_decrypt_blocks(key, &iv, &all_ct);
            let actual_crc = crc32fast::hash(&all_plain[4..total_plain_len]);
            if actual_crc != expected_crc {
                return Err(SourceError::Unsupported(
                    "wrong password or corrupted RAR5 encrypted header".into(),
                ));
            }
            let body = all_plain[cur..total_plain_len].to_vec();
            (body, pos + 16 + total_ct_len as u64)
        } else {
            if pos + 7 > vol.size {
                break;
            }
            let prefix_len = 14usize.min((vol.size - pos) as usize);
            let prefix = rd.read_at(pos, prefix_len).await?;
            let expected_crc = u32::from_le_bytes(prefix[0..4].try_into().unwrap());
            let mut cur = 4usize;
            let head_size = usize::try_from(read_vint(&prefix, &mut cur)?)
                .map_err(|_| SourceError::Unexpected("RAR5 header size overflow".into()))?;
            if head_size == 0 || head_size > MAX_HEADER_BYTES {
                return Err(SourceError::Unexpected("RAR5 header exceeds limit".into()));
            }
            let raw = rd.read_at(pos + 4, (cur - 4) + head_size).await?;
            let actual_crc = crc32fast::hash(&raw);
            if actual_crc != expected_crc {
                return Err(SourceError::Unexpected("RAR5 header CRC mismatch".into()));
            }
            let body = raw[(cur - 4)..].to_vec();
            (body, pos + 4 + raw.len() as u64)
        };

        let mut cur = 0usize;
        let head_type = read_vint(&hdr_bytes, &mut cur)?;
        let head_flags = read_vint(&hdr_bytes, &mut cur)?;
        let extra_size = if head_flags & 0x0001 != 0 {
            usize::try_from(read_vint(&hdr_bytes, &mut cur)?)
                .map_err(|_| SourceError::Unexpected("RAR5 extra_size overflow".into()))?
        } else {
            0
        };
        let data_size = if head_flags & 0x0002 != 0 {
            read_vint(&hdr_bytes, &mut cur)?
        } else {
            0
        };
        let split_before = head_flags & 0x0008 != 0;
        let split_after = head_flags & 0x0010 != 0;

        let data_offset = next_pos;
        pos = next_pos
            .checked_add(data_size)
            .ok_or_else(|| SourceError::Unexpected("RAR5 data offset overflow".into()))?;

        match head_type {
            // 1 = Main Archive Header
            1 => {
                let arch_flags = read_vint(&hdr_bytes, &mut cur)?;
                if arch_flags & 0x0002 != 0 {
                    volume_number = Some(read_vint(&hdr_bytes, &mut cur)?);
                } else if arch_flags & 0x0001 != 0 {
                    // Volume flag without explicit volume number means first volume (0).
                    volume_number = Some(0);
                }
            }
            // 4 = Archive Encryption Header (-hp)
            4 => {
                let enc_ver = read_vint(&hdr_bytes, &mut cur)?;
                if enc_ver != 0 {
                    return Err(SourceError::Unsupported(format!(
                        "unsupported RAR5 encryption version {enc_ver}"
                    )));
                }
                let enc_flags = read_vint(&hdr_bytes, &mut cur)?;
                let kdf_count = *hdr_bytes
                    .get(cur)
                    .ok_or_else(|| SourceError::Unexpected("truncated RAR5 kdf_count".into()))?;
                cur += 1;
                if kdf_count > RAR5_MAX_KDF_COUNT {
                    return Err(SourceError::Unsupported(format!(
                        "RAR5 KDF count {kdf_count} exceeds safety limit"
                    )));
                }
                if cur + 16 > hdr_bytes.len() {
                    return Err(SourceError::Unexpected("truncated RAR5 salt".into()));
                }
                let salt: [u8; 16] = hdr_bytes[cur..cur + 16].try_into().unwrap();
                cur += 16;
                let check_val: Option<[u8; 12]> = if enc_flags & 0x0001 != 0 {
                    if cur + 12 > hdr_bytes.len() {
                        return Err(SourceError::Unexpected(
                            "truncated RAR5 password check".into(),
                        ));
                    }
                    let c: [u8; 12] = hdr_bytes[cur..cur + 12].try_into().unwrap();
                    Some(c)
                } else {
                    None
                };
                let derived = derive_rar5_key_cached(password, &salt, kdf_count, kdf_cache)?;
                if let Some(cv) = check_val {
                    verify_rar5_check_value(&derived, &cv)?;
                }
                hdr_key = Some(derived.key);
            }
            // 2 = File Header
            2 => {
                let file_flags = read_vint(&hdr_bytes, &mut cur)?;
                let is_dir = file_flags & 0x0001 != 0;
                let unpacked_size = read_vint(&hdr_bytes, &mut cur)?;
                let _attrs = read_vint(&hdr_bytes, &mut cur)?;
                if file_flags & 0x0002 != 0 {
                    let _mtime = read_le32(&hdr_bytes, &mut cur)?;
                }
                if file_flags & 0x0004 != 0 {
                    let _crc32 = read_le32(&hdr_bytes, &mut cur)?;
                }
                let comp_info = read_vint(&hdr_bytes, &mut cur)?;
                let method = ((comp_info >> 7) & 0x07) as u8;
                let _host_os = read_vint(&hdr_bytes, &mut cur)?;
                let name_len = usize::try_from(read_vint(&hdr_bytes, &mut cur)?)
                    .map_err(|_| SourceError::Unexpected("RAR5 name_len overflow".into()))?;
                if cur + name_len > hdr_bytes.len() {
                    return Err(SourceError::Unexpected("truncated RAR5 filename".into()));
                }
                let raw_name =
                    String::from_utf8_lossy(&hdr_bytes[cur..cur + name_len]).into_owned();
                cur += name_len;

                // Parse Extra Area looking for record type 0x01 (File Encryption).
                let mut encryption = None;
                if extra_size > 0 && cur + extra_size <= hdr_bytes.len() {
                    let extra = &hdr_bytes[cur..cur + extra_size];
                    let mut epos = 0usize;
                    while epos < extra.len() {
                        let rec_size =
                            usize::try_from(read_vint(extra, &mut epos)?).map_err(|_| {
                                SourceError::Unexpected("RAR5 extra rec overflow".into())
                            })?;
                        if epos + rec_size > extra.len() {
                            break;
                        }
                        let rec_end = epos + rec_size;
                        let rec_type = read_vint(extra, &mut epos)?;
                        if rec_type == 0x01 {
                            let enc_ver = read_vint(extra, &mut epos)?;
                            if enc_ver != 0 {
                                return Err(SourceError::Unsupported(format!(
                                    "unsupported RAR5 file encryption version {enc_ver}"
                                )));
                            }
                            let enc_flags = read_vint(extra, &mut epos)?;
                            let kdf_count = *extra.get(epos).ok_or_else(|| {
                                SourceError::Unexpected("truncated RAR5 file kdf_count".into())
                            })?;
                            epos += 1;
                            if kdf_count > RAR5_MAX_KDF_COUNT {
                                return Err(SourceError::Unsupported(format!(
                                    "RAR5 file KDF count {kdf_count} exceeds safety limit"
                                )));
                            }
                            if epos + 32 > rec_end {
                                return Err(SourceError::Unexpected(
                                    "truncated RAR5 file salt/iv".into(),
                                ));
                            }
                            let salt: [u8; 16] = extra[epos..epos + 16].try_into().unwrap();
                            let iv: [u8; 16] = extra[epos + 16..epos + 32].try_into().unwrap();
                            epos += 32;
                            let check_val: Option<[u8; 12]> = if enc_flags & 0x0001 != 0 {
                                if epos + 12 > rec_end {
                                    return Err(SourceError::Unexpected(
                                        "truncated RAR5 file check value".into(),
                                    ));
                                }
                                Some(extra[epos..epos + 12].try_into().unwrap())
                            } else {
                                None
                            };
                            let derived =
                                derive_rar5_key_cached(password, &salt, kdf_count, kdf_cache)?;
                            if let Some(cv) = check_val {
                                verify_rar5_check_value(&derived, &cv)?;
                            }
                            encryption = Some((derived.key, iv));
                        }
                        epos = rec_end;
                    }
                }

                files.push(Rar5FileHeader {
                    raw_name,
                    is_dir,
                    unpacked_size,
                    method,
                    split_before,
                    split_after,
                    data_offset,
                    data_size,
                    encryption,
                });
            }
            // 5 = End of Archive
            5 => break,
            // 3 = Service Header (CMT, RR, QO) or other unknown skippable block
            _ => {}
        }
    }

    Ok(Rar5ParsedVolume {
        volume_number,
        files,
    })
}

fn verify_rar5_check_value(
    derived: &Rar5DerivedKey,
    check_value: &[u8; 12],
) -> Result<(), SourceError> {
    if check_value[0..8] != derived.psw_check || check_value[8..12] != derived.psw_check_csum {
        return Err(SourceError::Unsupported(
            "wrong password for encrypted RAR5 archive".into(),
        ));
    }
    Ok(())
}

fn derive_rar5_key_cached(
    password: Option<&str>,
    salt: &[u8; 16],
    kdf_count: u8,
    cache: &mut HashMap<(Vec<u8>, u8), Rar5DerivedKey>,
) -> Result<Rar5DerivedKey, SourceError> {
    let pw = password.filter(|s| !s.is_empty()).ok_or_else(|| {
        SourceError::Unsupported("encrypted RAR5 archive requires a password".into())
    })?;
    let cache_key = (salt.to_vec(), kdf_count);
    if let Some(hit) = cache.get(&cache_key) {
        return Ok(hit.clone());
    }
    let derived = derive_rar5_key(pw.as_bytes(), salt, kdf_count);
    cache.insert(cache_key, derived.clone());
    Ok(derived)
}

/// Official RAR5 PBKDF2-HMAC-SHA256 key derivation (`crypt5.cpp`):
/// * `1 << kdf_count` iterations -> 32-byte AES-256 key
/// * +16 iterations -> 32-byte HMAC hash key
/// * +16 iterations -> 32-byte password check seed, XOR-folded to 8 bytes + 4-byte SHA-256 checksum
fn derive_rar5_key(password: &[u8], salt: &[u8; 16], kdf_count: u8) -> Rar5DerivedKey {
    let mut key_block = [0u8; 64];
    if password.len() > 64 {
        let hashed = Sha256::digest(password);
        key_block[..32].copy_from_slice(&hashed);
    } else {
        key_block[..password.len()].copy_from_slice(password);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5Cu8; 64];
    for i in 0..64 {
        ipad[i] ^= key_block[i];
        opad[i] ^= key_block[i];
    }
    let mut inner_base = Sha256::new();
    inner_base.update(ipad);
    let mut outer_base = Sha256::new();
    outer_base.update(opad);

    let prf = |data: &[u8]| -> [u8; 32] {
        let mut inner = inner_base.clone();
        inner.update(data);
        let ih = inner.finalize();
        let mut outer = outer_base.clone();
        outer.update(ih);
        outer.finalize().into()
    };

    let iterations = 1u32 << kdf_count;
    let mut salt_blk = [0u8; 20];
    salt_blk[..16].copy_from_slice(salt);
    salt_blk[19] = 1;

    let mut u = prf(&salt_blk);
    let mut t = u;
    for _ in 1..iterations {
        u = prf(&u);
        for i in 0..32 {
            t[i] ^= u[i];
        }
    }
    let key = t;

    // +16 iterations for hash key
    for _ in 0..16 {
        u = prf(&u);
        for i in 0..32 {
            t[i] ^= u[i];
        }
    }
    // +16 iterations for password check value
    for _ in 0..16 {
        u = prf(&u);
        for i in 0..32 {
            t[i] ^= u[i];
        }
    }
    let mut psw_check = [0u8; 8];
    for (i, &b) in t.iter().enumerate() {
        psw_check[i % 8] ^= b;
    }
    let csum_full = Sha256::digest(psw_check);
    let psw_check_csum: [u8; 4] = csum_full[..4].try_into().unwrap();
    Rar5DerivedKey {
        key,
        psw_check,
        psw_check_csum,
    }
}

// ------------------------------------------------------------ RAR4 --

struct Rar4ParsedVolume {
    files: Vec<Rar4FileHeader>,
}

struct Rar4FileHeader {
    raw_name: String,
    is_dir: bool,
    unpacked_size: u64,
    pack_size: u64,
    method: u8,
    split_before: bool,
    split_after: bool,
    data_offset: u64,
    encryption: Option<([u8; 16], [u8; 16])>,
}

type Rar4KdfCache = HashMap<Option<[u8; 8]>, ([u8; 16], [u8; 16])>;

async fn parse_rar4_volume(
    vol: &VolumeSlice,
    password: Option<&str>,
    kdf_cache: &mut Rar4KdfCache,
) -> Result<Rar4ParsedVolume, SourceError> {
    let mut rd = VolReader::new(vol);
    let sig = rd.read_at(0, 7).await?;
    if sig != RAR4_MAGIC {
        return Err(SourceError::Unsupported("invalid RAR4 signature".into()));
    }
    let mut pos = 7u64;
    let mut hdr_encrypted = false;
    let mut files = Vec::new();

    for _ in 0..65_536 {
        let (hdr, head_type, head_flags, header_wire_len) = if hdr_encrypted {
            if pos + 24 > vol.size {
                break;
            }
            let salt_raw = rd.read_at(pos, 8).await?;
            let salt: [u8; 8] = salt_raw.try_into().unwrap();
            let pw = password.filter(|s| !s.is_empty()).ok_or_else(|| {
                SourceError::Unsupported("encrypted RAR4 archive (-hp) requires a password".into())
            })?;
            let (key, iv) = *kdf_cache
                .entry(Some(salt))
                .or_insert_with(|| derive_rar4_key_iv(pw, Some(&salt)));
            let ct0 = rd.read_at(pos + 8, 16).await?;
            let p0 = aes128_decrypt_blocks(&key, &iv, &ct0);
            let head_crc = u16::from_le_bytes([p0[0], p0[1]]);
            let head_type = p0[2];
            let head_flags = u16::from_le_bytes([p0[3], p0[4]]);
            let head_size = u16::from_le_bytes([p0[5], p0[6]]) as usize;
            let ct_len = head_size.div_ceil(16) * 16;
            if head_size < 7 || pos + 8 + ct_len as u64 > vol.size {
                return Err(SourceError::Unsupported(
                    "wrong password or corrupted RAR4 encrypted header".into(),
                ));
            }
            let plain = if ct_len <= 16 {
                p0
            } else {
                let all_ct = rd.read_at(pos + 8, ct_len).await?;
                aes128_decrypt_blocks(&key, &iv, &all_ct)
            };
            let hdr = plain[..head_size].to_vec();
            let calc_crc = (crc32fast::hash(&hdr[2..]) & 0xFFFF) as u16;
            if calc_crc != head_crc {
                return Err(SourceError::Unsupported(
                    "wrong password or corrupted RAR4 encrypted header".into(),
                ));
            }
            (hdr, head_type, head_flags, 8 + ct_len as u64)
        } else {
            if pos + 7 > vol.size {
                break;
            }
            let base = rd.read_at(pos, 7).await?;
            let head_crc = u16::from_le_bytes([base[0], base[1]]);
            let head_type = base[2];
            let head_flags = u16::from_le_bytes([base[3], base[4]]);
            let head_size = u16::from_le_bytes([base[5], base[6]]) as usize;
            if head_size < 7 || pos + head_size as u64 > vol.size {
                break;
            }
            let hdr = rd.read_at(pos, head_size).await?;
            let calc_crc = (crc32fast::hash(&hdr[2..]) & 0xFFFF) as u16;
            if calc_crc != head_crc {
                return Err(SourceError::Unexpected("RAR4 header CRC mismatch".into()));
            }
            (hdr, head_type, head_flags, head_size as u64)
        };

        // Main Archive Header (`0x73`)
        if head_type == 0x73 && head_flags & 0x0080 != 0 {
            hdr_encrypted = true;
        }

        // End of Archive (`0x7B`)
        if head_type == 0x7B {
            break;
        }

        // File Header (`0x74`)
        if head_type == 0x74 {
            if hdr.len() < 32 {
                return Err(SourceError::Unexpected("truncated RAR4 file header".into()));
            }
            let pack_lo = u32::from_le_bytes(hdr[7..11].try_into().unwrap());
            let unp_lo = u32::from_le_bytes(hdr[11..15].try_into().unwrap());
            let method = hdr[25];
            let name_size = u16::from_le_bytes(hdr[26..28].try_into().unwrap()) as usize;

            let mut cur = 32usize;
            let (pack_hi, unp_hi) = if head_flags & 0x0100 != 0 {
                if cur + 8 > hdr.len() {
                    return Err(SourceError::Unexpected(
                        "truncated RAR4 64-bit sizes".into(),
                    ));
                }
                let ph = u32::from_le_bytes(hdr[cur..cur + 4].try_into().unwrap());
                let uh = u32::from_le_bytes(hdr[cur + 4..cur + 8].try_into().unwrap());
                cur += 8;
                (ph, uh)
            } else {
                (0u32, 0u32)
            };
            let pack_size = (u64::from(pack_hi) << 32) | u64::from(pack_lo);
            let unpacked_size = (u64::from(unp_hi) << 32) | u64::from(unp_lo);

            if cur + name_size > hdr.len() {
                return Err(SourceError::Unexpected("truncated RAR4 filename".into()));
            }
            let raw_name = decode_rar4_name(&hdr[cur..cur + name_size], head_flags & 0x0200 != 0);
            cur += name_size;

            let salt: Option<[u8; 8]> = if head_flags & 0x0400 != 0 {
                if cur + 8 > hdr.len() {
                    return Err(SourceError::Unexpected("truncated RAR4 salt".into()));
                }
                Some(hdr[cur..cur + 8].try_into().unwrap())
            } else {
                None
            };

            let encryption = if head_flags & 0x0004 != 0 {
                let pw = password.filter(|s| !s.is_empty()).ok_or_else(|| {
                    SourceError::Unsupported("encrypted RAR4 archive requires a password".into())
                })?;
                let pair = *kdf_cache
                    .entry(salt)
                    .or_insert_with(|| derive_rar4_key_iv(pw, salt.as_ref()));
                Some(pair)
            } else {
                None
            };

            let is_dir = (head_flags & 0x00E0) == 0x00E0;
            let split_before = head_flags & 0x0001 != 0;
            let split_after = head_flags & 0x0002 != 0;
            let data_offset = pos + header_wire_len;
            pos = data_offset
                .checked_add(pack_size)
                .ok_or_else(|| SourceError::Unexpected("RAR4 pack offset overflow".into()))?;

            files.push(Rar4FileHeader {
                raw_name,
                is_dir,
                unpacked_size,
                pack_size,
                method,
                split_before,
                split_after,
                data_offset,
                encryption,
            });
        } else {
            let add_size = if head_flags & 0x8000 != 0 && hdr.len() >= 11 {
                u64::from(u32::from_le_bytes(hdr[7..11].try_into().unwrap()))
            } else {
                0
            };
            pos = pos
                .checked_add(header_wire_len)
                .and_then(|v| v.checked_add(add_size))
                .ok_or_else(|| SourceError::Unexpected("RAR4 skip offset overflow".into()))?;
        }
    }

    Ok(Rar4ParsedVolume { files })
}

fn decode_rar4_name(raw: &[u8], unicode_flag: bool) -> String {
    if !unicode_flag {
        return String::from_utf8_lossy(raw).into_owned();
    }
    // RAR4 unicode filenames store ASCII before NUL (followed by encoded UTF-16).
    let ascii = raw.split(|&b| b == 0).next().unwrap_or(raw);
    String::from_utf8_lossy(ascii).into_owned()
}

/// Official RAR 2.9+/RAR4 AES-128-CBC key + IV derivation (`crypt3.cpp`):
/// 262,144 SHA-1 rounds over `UTF16LE(password) || salt || round_le24`,
/// including the historical `sha1_process_rar29` mutation for passwords >28 chars.
fn derive_rar4_key_iv(password: &str, salt: Option<&[u8; 8]>) -> ([u8; 16], [u8; 16]) {
    const ROUNDS: u32 = 0x40000;
    const INTERVAL: u32 = ROUNDS / 16;

    let mut raw = Vec::with_capacity(password.len() * 2 + 8);
    for u in password.encode_utf16() {
        raw.extend_from_slice(&u.to_le_bytes());
    }
    if let Some(s) = salt {
        raw.extend_from_slice(s);
    }

    let mut sha = Sha1::new();
    let mut iv = [0u8; 16];
    for i in 0..ROUNDS {
        sha.update_rar29(&mut raw);
        let p = [i as u8, (i >> 8) as u8, (i >> 16) as u8];
        sha.update(&p);
        if i % INTERVAL == 0 {
            let words = sha.clone().finalize_words();
            iv[(i / INTERVAL) as usize] = words[4] as u8;
        }
    }
    let words = sha.finalize_words();
    let mut key = [0u8; 16];
    for (idx, w) in words[..4].iter().enumerate() {
        key[idx * 4..idx * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    (key, iv)
}

/// Minimal FIPS 180-4 SHA-1 used exclusively for legacy RAR4 KDF (`crypt3.cpp`),
/// avoiding an extra crate dependency in the workspace.
#[derive(Clone)]
struct Sha1 {
    h: [u32; 5],
    buf: [u8; 64],
    buf_len: usize,
    total_len: u64,
}

impl Sha1 {
    fn new() -> Self {
        Self {
            h: [
                0x6745_2301,
                0xEFCD_AB89,
                0x98BA_DCFE,
                0x1032_5476,
                0xC3D2_E1F0,
            ],
            buf: [0u8; 64],
            buf_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;
        if self.buf_len > 0 {
            let take = (64 - self.buf_len).min(data.len());
            self.buf[self.buf_len..self.buf_len + take].copy_from_slice(&data[..take]);
            self.buf_len += take;
            data = &data[take..];
            if self.buf_len == 64 {
                let blk = self.buf;
                self.compress(&blk);
                self.buf_len = 0;
            }
        }
        while data.len() >= 64 {
            let blk: [u8; 64] = data[..64].try_into().unwrap();
            self.compress(&blk);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    /// Matches unrar's `sha1_process_rar29` quirk: any full 64-byte block processed
    /// directly out of `data` is overwritten with the final expanded SHA-1 words.
    fn update_rar29(&mut self, data: &mut [u8]) {
        let len = data.len();
        let mut j = self.buf_len;
        self.total_len += len as u64;
        let mut i = 0usize;
        if j + len >= 64 {
            i = 64 - j;
            self.buf[j..64].copy_from_slice(&data[..i]);
            let blk = self.buf;
            self.compress(&blk);
            while i + 64 <= len {
                let blk: [u8; 64] = data[i..i + 64].try_into().unwrap();
                let final_w = self.compress_returning_workspace(&blk);
                for (k, &word) in final_w.iter().enumerate() {
                    data[i + k * 4..i + k * 4 + 4].copy_from_slice(&word.to_le_bytes());
                }
                i += 64;
            }
            j = 0;
        }
        if i < len {
            let rem = len - i;
            self.buf[j..j + rem].copy_from_slice(&data[i..]);
            j += rem;
        }
        self.buf_len = j;
    }

    fn finalize_words(mut self) -> [u32; 5] {
        let bit_len = self.total_len * 8;
        self.update(&[0x80]);
        if self.buf_len > 56 {
            let pad = [0u8; 64];
            let rem = 64 - self.buf_len;
            self.update(&pad[..rem]);
        }
        let pad = [0u8; 56];
        let rem = 56 - self.buf_len;
        self.update(&pad[..rem]);
        self.update(&bit_len.to_be_bytes());
        self.h
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let _ = self.compress_returning_workspace(block);
    }

    fn compress_returning_workspace(&mut self, block: &[u8; 64]) -> [u32; 16] {
        let mut w = [0u32; 16];
        for i in 0..16 {
            w[i] = u32::from_be_bytes(block[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let [mut a, mut b, mut c, mut d, mut e] = self.h;
        for i in 0..80 {
            let wi = if i < 16 {
                w[i]
            } else {
                let v = (w[(i + 13) & 15] ^ w[(i + 8) & 15] ^ w[(i + 2) & 15] ^ w[i & 15])
                    .rotate_left(1);
                w[i & 15] = v;
                v
            };
            let (f, k) = match i {
                0..=19 => ((b & c) | ((!b) & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        self.h[0] = self.h[0].wrapping_add(a);
        self.h[1] = self.h[1].wrapping_add(b);
        self.h[2] = self.h[2].wrapping_add(c);
        self.h[3] = self.h[3].wrapping_add(d);
        self.h[4] = self.h[4].wrapping_add(e);
        w
    }
}

// -------------------------------------------------- AES-CBC streaming --

fn aes256_decrypt_blocks(key: &[u8; 32], iv: &[u8; 16], ct: &[u8]) -> Vec<u8> {
    let mut dec = cbc::Decryptor::<Aes256>::new(key.into(), iv.into());
    let mut out = Vec::with_capacity(ct.len());
    for &arr in ct.as_chunks::<16>().0 {
        let mut b = Block::<cbc::Decryptor<Aes256>>::from(arr);
        dec.decrypt_block(&mut b);
        out.extend_from_slice(&b);
    }
    out
}

fn aes128_decrypt_blocks(key: &[u8; 16], iv: &[u8; 16], ct: &[u8]) -> Vec<u8> {
    let mut dec = cbc::Decryptor::<Aes128>::new(key.into(), iv.into());
    let mut out = Vec::with_capacity(ct.len());
    for &arr in ct.as_chunks::<16>().0 {
        let mut b = Block::<cbc::Decryptor<Aes128>>::from(arr);
        dec.decrypt_block(&mut b);
        out.extend_from_slice(&b);
    }
    out
}

fn aes256_decrypt_stream(
    inner: futures::stream::BoxStream<'static, Result<Bytes, SourceError>>,
    key: [u8; 32],
    iv: [u8; 16],
    skip_prefix: usize,
    remaining: u64,
) -> impl futures::Stream<Item = Result<Bytes, SourceError>> {
    struct State {
        inner: futures::stream::BoxStream<'static, Result<Bytes, SourceError>>,
        dec: cbc::Decryptor<Aes256>,
        carry: [u8; 16],
        carry_len: usize,
        skip_prefix: usize,
        remaining: u64,
    }
    let st = State {
        inner,
        dec: cbc::Decryptor::<Aes256>::new((&key).into(), (&iv).into()),
        carry: [0u8; 16],
        carry_len: 0,
        skip_prefix,
        remaining,
    };
    stream::try_unfold(st, |mut st| async move {
        loop {
            if st.remaining == 0 {
                return Ok(None);
            }
            match st.inner.next().await {
                Some(Ok(chunk)) => {
                    let mut plain = Vec::with_capacity(chunk.len() + 16);
                    let mut src = chunk.as_ref();
                    if st.carry_len > 0 {
                        let need = (16 - st.carry_len).min(src.len());
                        st.carry[st.carry_len..st.carry_len + need].copy_from_slice(&src[..need]);
                        st.carry_len += need;
                        src = &src[need..];
                        if st.carry_len == 16 {
                            let mut b = Block::<cbc::Decryptor<Aes256>>::from(st.carry);
                            st.dec.decrypt_block(&mut b);
                            plain.extend_from_slice(&b);
                            st.carry_len = 0;
                        }
                    }
                    let (chunks, tail) = src.as_chunks::<16>();
                    for &arr in chunks {
                        let mut b = Block::<cbc::Decryptor<Aes256>>::from(arr);
                        st.dec.decrypt_block(&mut b);
                        plain.extend_from_slice(&b);
                    }
                    if !tail.is_empty() {
                        st.carry[..tail.len()].copy_from_slice(tail);
                        st.carry_len = tail.len();
                    }
                    if plain.is_empty() {
                        continue;
                    }
                    if st.skip_prefix > 0 {
                        let drop_n = st.skip_prefix.min(plain.len());
                        plain.drain(..drop_n);
                        st.skip_prefix -= drop_n;
                    }
                    if plain.is_empty() {
                        continue;
                    }
                    let take = (st.remaining as usize).min(plain.len());
                    plain.truncate(take);
                    st.remaining -= take as u64;
                    return Ok(Some((Bytes::from(plain), st)));
                }
                Some(Err(e)) => return Err(e),
                None => return Err(SourceError::Changed),
            }
        }
    })
}

fn aes128_decrypt_stream(
    inner: futures::stream::BoxStream<'static, Result<Bytes, SourceError>>,
    key: [u8; 16],
    iv: [u8; 16],
    skip_prefix: usize,
    remaining: u64,
) -> impl futures::Stream<Item = Result<Bytes, SourceError>> {
    struct State {
        inner: futures::stream::BoxStream<'static, Result<Bytes, SourceError>>,
        dec: cbc::Decryptor<Aes128>,
        carry: [u8; 16],
        carry_len: usize,
        skip_prefix: usize,
        remaining: u64,
    }
    let st = State {
        inner,
        dec: cbc::Decryptor::<Aes128>::new((&key).into(), (&iv).into()),
        carry: [0u8; 16],
        carry_len: 0,
        skip_prefix,
        remaining,
    };
    stream::try_unfold(st, |mut st| async move {
        loop {
            if st.remaining == 0 {
                return Ok(None);
            }
            match st.inner.next().await {
                Some(Ok(chunk)) => {
                    let mut plain = Vec::with_capacity(chunk.len() + 16);
                    let mut src = chunk.as_ref();
                    if st.carry_len > 0 {
                        let need = (16 - st.carry_len).min(src.len());
                        st.carry[st.carry_len..st.carry_len + need].copy_from_slice(&src[..need]);
                        st.carry_len += need;
                        src = &src[need..];
                        if st.carry_len == 16 {
                            let mut b = Block::<cbc::Decryptor<Aes128>>::from(st.carry);
                            st.dec.decrypt_block(&mut b);
                            plain.extend_from_slice(&b);
                            st.carry_len = 0;
                        }
                    }
                    let (chunks, tail) = src.as_chunks::<16>();
                    for &arr in chunks {
                        let mut b = Block::<cbc::Decryptor<Aes128>>::from(arr);
                        st.dec.decrypt_block(&mut b);
                        plain.extend_from_slice(&b);
                    }
                    if !tail.is_empty() {
                        st.carry[..tail.len()].copy_from_slice(tail);
                        st.carry_len = tail.len();
                    }
                    if plain.is_empty() {
                        continue;
                    }
                    if st.skip_prefix > 0 {
                        let drop_n = st.skip_prefix.min(plain.len());
                        plain.drain(..drop_n);
                        st.skip_prefix -= drop_n;
                    }
                    if plain.is_empty() {
                        continue;
                    }
                    let take = (st.remaining as usize).min(plain.len());
                    plain.truncate(take);
                    st.remaining -= take as u64;
                    return Ok(Some((Bytes::from(plain), st)));
                }
                Some(Err(e)) => return Err(e),
                None => return Err(SourceError::Changed),
            }
        }
    })
}

fn take_bounded_stream(
    inner: futures::stream::BoxStream<'static, Result<Bytes, SourceError>>,
    skip: u64,
    remaining: u64,
) -> impl futures::Stream<Item = Result<Bytes, SourceError>> {
    stream::try_unfold(
        (inner, skip, remaining),
        |(mut inner, mut skip, mut remaining)| async move {
            loop {
                if remaining == 0 {
                    return Ok(None);
                }
                match inner.next().await {
                    Some(Ok(mut chunk)) => {
                        if skip > 0 {
                            let drop_n = (skip as usize).min(chunk.len());
                            chunk = chunk.slice(drop_n..);
                            skip -= drop_n as u64;
                        }
                        if chunk.is_empty() {
                            continue;
                        }
                        let take = (remaining as usize).min(chunk.len());
                        remaining -= take as u64;
                        return Ok(Some((chunk.slice(..take), (inner, skip, remaining))));
                    }
                    Some(Err(e)) => return Err(e),
                    None => return Err(SourceError::Changed),
                }
            }
        },
    )
}

fn split_archive_path(raw: &str) -> (Vec<String>, String) {
    let mut parts: Vec<String> = raw
        .split(['/', '\\'])
        .map(str::trim)
        .filter(|c| !c.is_empty() && *c != "." && *c != "..")
        .map(ToOwned::to_owned)
        .collect();
    let name = parts.pop().unwrap_or_default();
    (parts, name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aes::cipher::BlockModeEncrypt;
    use futures::TryStreamExt;

    struct MemSource(Vec<u8>);

    #[async_trait]
    impl ByteSource for MemSource {
        async fn open(&self, offset: u64) -> Result<OpenedStream, SourceError> {
            let start = (offset as usize).min(self.0.len());
            let chunks: Vec<Result<Bytes, SourceError>> = self.0[start..]
                .chunks(1024)
                .map(|c| Ok(Bytes::copy_from_slice(c)))
                .collect();
            Ok(OpenedStream {
                stream: stream::iter(chunks).boxed(),
                start_offset: start as u64,
                validators: Validators {
                    size: Some(self.0.len() as u64),
                    ..Default::default()
                },
                range_supported: true,
                name_hints: NameHints::default(),
            })
        }

        async fn open_range(&self, start: u64, end: u64) -> Result<OpenedStream, SourceError> {
            let s = (start as usize).min(self.0.len());
            let e = (end as usize).min(self.0.len());
            let chunks: Vec<Result<Bytes, SourceError>> = self.0[s..e]
                .chunks(1024)
                .map(|c| Ok(Bytes::copy_from_slice(c)))
                .collect();
            Ok(OpenedStream {
                stream: stream::iter(chunks).boxed(),
                start_offset: s as u64,
                validators: Validators {
                    size: Some(self.0.len() as u64),
                    ..Default::default()
                },
                range_supported: true,
                name_hints: NameHints::default(),
            })
        }
    }

    fn write_vint(out: &mut Vec<u8>, mut val: u64) {
        loop {
            let mut b = (val & 0x7F) as u8;
            val >>= 7;
            if val != 0 {
                b |= 0x80;
            }
            out.push(b);
            if val == 0 {
                break;
            }
        }
    }

    fn aes256_encrypt_padded(key: &[u8; 32], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let padded_len = plain.len().div_ceil(16).max(1) * 16;
        let mut padded = vec![0u8; padded_len];
        padded[..plain.len()].copy_from_slice(plain);
        let mut enc = cbc::Encryptor::<Aes256>::new(key.into(), iv.into());
        let mut out = Vec::with_capacity(padded_len);
        for &arr in padded.as_chunks::<16>().0 {
            let mut b = Block::<cbc::Encryptor<Aes256>>::from(arr);
            enc.encrypt_block(&mut b);
            out.extend_from_slice(&b);
        }
        out
    }

    fn aes128_encrypt_padded(key: &[u8; 16], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
        let padded_len = plain.len().div_ceil(16).max(1) * 16;
        let mut padded = vec![0u8; padded_len];
        padded[..plain.len()].copy_from_slice(plain);
        let mut enc = cbc::Encryptor::<Aes128>::new(key.into(), iv.into());
        let mut out = Vec::with_capacity(padded_len);
        for &arr in padded.as_chunks::<16>().0 {
            let mut b = Block::<cbc::Encryptor<Aes128>>::from(arr);
            enc.encrypt_block(&mut b);
            out.extend_from_slice(&b);
        }
        out
    }

    fn rar5_pack_block(body: &[u8], hdr_enc: Option<(&[u8; 32], &[u8; 16])>) -> Vec<u8> {
        let mut inner = Vec::new();
        write_vint(&mut inner, body.len() as u64);
        inner.extend_from_slice(body);
        let crc = crc32fast::hash(&inner);
        let mut raw = Vec::with_capacity(4 + inner.len());
        raw.extend_from_slice(&crc.to_le_bytes());
        raw.extend_from_slice(&inner);
        if let Some((key, iv)) = hdr_enc {
            let mut out = Vec::new();
            out.extend_from_slice(iv);
            out.extend_from_slice(&aes256_encrypt_padded(key, iv, &raw));
            out
        } else {
            raw
        }
    }

    fn build_rar5_volumes(
        inner_name: &str,
        payload: &[u8],
        splits: &[usize],
        password: Option<&str>,
        encrypt_headers: bool,
    ) -> Vec<Vec<u8>> {
        let kdf_count = 6u8;
        let hdr_salt = [0x11u8; 16];
        let hdr_derived = password.map(|pw| derive_rar5_key(pw.as_bytes(), &hdr_salt, kdf_count));

        // Like real WinRAR, encrypt the entire file payload as one continuous
        // AES-256-CBC stream, then slice ciphertext across volumes at arbitrary
        // (even non-16-byte-aligned) boundaries.
        let (full_packed, file_extra) = if let Some(pw) = password {
            let fsalt = [0x42u8; 16];
            let fiv = [0x63u8; 16];
            let d = derive_rar5_key(pw.as_bytes(), &fsalt, kdf_count);
            let ct = aes256_encrypt_padded(&d.key, &fiv, payload);
            let mut rec = Vec::new();
            write_vint(&mut rec, 0x01); // File encryption record
            write_vint(&mut rec, 0);
            write_vint(&mut rec, 0x0001); // check value
            rec.push(kdf_count);
            rec.extend_from_slice(&fsalt);
            rec.extend_from_slice(&fiv);
            rec.extend_from_slice(&d.psw_check);
            rec.extend_from_slice(&d.psw_check_csum);
            let mut ex = Vec::new();
            write_vint(&mut ex, rec.len() as u64);
            ex.extend_from_slice(&rec);
            (ct, ex)
        } else {
            (payload.to_vec(), Vec::new())
        };

        let mut ranges = Vec::new();
        let mut off = 0usize;
        for &cut in splits {
            ranges.push((off, cut));
            off = cut;
        }
        ranges.push((off, full_packed.len()));

        let mut vols = Vec::with_capacity(ranges.len());
        for (vi, (s, e)) in ranges.iter().enumerate() {
            let mut vol = RAR5_MAGIC.to_vec();
            let packed_data = &full_packed[*s..*e];

            let hdr_enc_key = if encrypt_headers {
                let d = hdr_derived.as_ref().unwrap();
                let mut cb = Vec::new();
                write_vint(&mut cb, 4); // HEAD_CRYPT
                write_vint(&mut cb, 0);
                write_vint(&mut cb, 0); // enc_version
                write_vint(&mut cb, 1); // check value present
                cb.push(kdf_count);
                cb.extend_from_slice(&hdr_salt);
                cb.extend_from_slice(&d.psw_check);
                cb.extend_from_slice(&d.psw_check_csum);
                vol.extend_from_slice(&rar5_pack_block(&cb, None));
                Some(d.key)
            } else {
                None
            };

            let iv_main = [(vi as u8).wrapping_add(0x20); 16];
            let mut main = Vec::new();
            write_vint(&mut main, 1); // HEAD_MAIN
            write_vint(&mut main, 0);
            write_vint(&mut main, 0x0001 | 0x0002); // volume + vol_num
            write_vint(&mut main, vi as u64);
            vol.extend_from_slice(&rar5_pack_block(
                &main,
                hdr_enc_key.as_ref().map(|k| (k, &iv_main)),
            ));

            let mut fh = Vec::new();
            write_vint(&mut fh, 2); // HEAD_FILE
            let mut flags = 0x0002u64; // data present
            if !file_extra.is_empty() {
                flags |= 0x0001;
            }
            if vi > 0 {
                flags |= 0x0008; // split before
            }
            if vi + 1 < ranges.len() {
                flags |= 0x0010; // split after
            }
            write_vint(&mut fh, flags);
            if !file_extra.is_empty() {
                write_vint(&mut fh, file_extra.len() as u64);
            }
            write_vint(&mut fh, packed_data.len() as u64);
            write_vint(&mut fh, 0); // file_flags
            write_vint(&mut fh, payload.len() as u64);
            write_vint(&mut fh, 0); // attrs
            write_vint(&mut fh, 0); // comp_info (method 0 = store)
            write_vint(&mut fh, 0); // host_os
            write_vint(&mut fh, inner_name.len() as u64);
            fh.extend_from_slice(inner_name.as_bytes());
            fh.extend_from_slice(&file_extra);

            let iv_file = [(vi as u8).wrapping_add(0x80); 16];
            vol.extend_from_slice(&rar5_pack_block(
                &fh,
                hdr_enc_key.as_ref().map(|k| (k, &iv_file)),
            ));
            vol.extend_from_slice(packed_data);

            let mut end = Vec::new();
            write_vint(&mut end, 5); // HEAD_ENDARC
            write_vint(&mut end, 0);
            write_vint(&mut end, u64::from(vi + 1 < ranges.len()));
            let iv_end = [(vi as u8).wrapping_add(0xA0); 16];
            vol.extend_from_slice(&rar5_pack_block(
                &end,
                hdr_enc_key.as_ref().map(|k| (k, &iv_end)),
            ));
            vols.push(vol);
        }
        vols
    }

    fn rar4_block(head_type: u8, flags: u16, body: &[u8]) -> Vec<u8> {
        let size = (7 + body.len()) as u16;
        let mut inner = Vec::with_capacity(5 + body.len());
        inner.push(head_type);
        inner.extend_from_slice(&flags.to_le_bytes());
        inner.extend_from_slice(&size.to_le_bytes());
        inner.extend_from_slice(body);
        let crc = (crc32fast::hash(&inner) & 0xFFFF) as u16;
        let mut out = Vec::with_capacity(2 + inner.len());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&inner);
        out
    }

    fn rar4_maybe_enc_block(
        head_type: u8,
        flags: u16,
        body: &[u8],
        hp_salt_key_iv: Option<([u8; 8], [u8; 16], [u8; 16])>,
    ) -> Vec<u8> {
        let raw = rar4_block(head_type, flags, body);
        if let Some((salt, key, iv)) = hp_salt_key_iv {
            let mut out = Vec::with_capacity(8 + raw.len() + 16);
            out.extend_from_slice(&salt);
            out.extend_from_slice(&aes128_encrypt_padded(&key, &iv, &raw));
            out
        } else {
            raw
        }
    }

    fn build_rar4_volumes(
        inner_name: &str,
        payload: &[u8],
        splits: &[usize],
        password: Option<&str>,
        encrypt_headers: bool,
    ) -> Vec<Vec<u8>> {
        let file_salt = [0x31u8; 8];
        let (full_packed, base_flags, hp_creds) = if let Some(pw) = password {
            let (key, iv) = derive_rar4_key_iv(pw, Some(&file_salt));
            let ct = aes128_encrypt_padded(&key, &iv, payload);
            let hp = if encrypt_headers {
                Some((file_salt, key, iv))
            } else {
                None
            };
            (ct, 0x0004u16 | 0x0400, hp)
        } else {
            (payload.to_vec(), 0u16, None)
        };

        let mut ranges = Vec::new();
        let mut off = 0usize;
        for &cut in splits {
            ranges.push((off, cut));
            off = cut;
        }
        ranges.push((off, full_packed.len()));

        let mut vols = Vec::with_capacity(ranges.len());
        for (vi, (s, e)) in ranges.iter().enumerate() {
            let mut vol = RAR4_MAGIC.to_vec();
            let main_flags = 0x0001u16 | if encrypt_headers { 0x0080 } else { 0 };
            vol.extend_from_slice(&rar4_block(0x73, main_flags, &[0u8; 6]));

            let packed = &full_packed[*s..*e];
            let mut flags = base_flags | 0x8000 | 0x0100; // LONG_BLOCK + LARGE (>4GB fields)
            if vi > 0 {
                flags |= 0x0001;
            }
            if vi + 1 < ranges.len() {
                flags |= 0x0002;
            }
            let mut body = Vec::new();
            body.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            body.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            body.push(2); // host_os
            body.extend_from_slice(&crc32fast::hash(payload).to_le_bytes());
            body.extend_from_slice(&0u32.to_le_bytes()); // ftime
            body.push(29); // unp_ver
            body.push(0x30); // method = store
            body.extend_from_slice(&(inner_name.len() as u16).to_le_bytes());
            body.extend_from_slice(&0u32.to_le_bytes()); // file_attr
            body.extend_from_slice(&0u32.to_le_bytes()); // high_pack
            body.extend_from_slice(&0u32.to_le_bytes()); // high_unp
            body.extend_from_slice(inner_name.as_bytes());
            if password.is_some() {
                body.extend_from_slice(&file_salt);
            }
            vol.extend_from_slice(&rar4_maybe_enc_block(0x74, flags, &body, hp_creds));
            vol.extend_from_slice(packed);
            vol.extend_from_slice(&rar4_maybe_enc_block(0x7B, 0x4000, &[], hp_creds));
            vols.push(vol);
        }
        vols
    }

    fn to_slices(vols: Vec<Vec<u8>>) -> Vec<VolumeSlice> {
        vols.into_iter()
            .map(|v| VolumeSlice {
                head_cache: v[..v.len().min(64)].to_vec(),
                size: v.len() as u64,
                source: Arc::new(MemSource(v)),
                nzb: None,
                offset: 0,
            })
            .collect()
    }

    async fn read_all(src: &dyn ByteSource, off: u64) -> Vec<u8> {
        let opened = src.open(off).await.unwrap();
        let chunks: Vec<Bytes> = opened.stream.try_collect().await.unwrap();
        chunks.concat()
    }

    async fn read_range(src: &dyn ByteSource, start: u64, end: u64) -> Vec<u8> {
        let opened = src.open_range(start, end).await.unwrap();
        assert_eq!(opened.start_offset, start);
        let chunks: Vec<Bytes> = opened.stream.try_collect().await.unwrap();
        chunks.concat()
    }

    #[test]
    fn rar_volume_keys_parse_modern_and_classic_sets() {
        assert_eq!(
            rar_volume_key("Movie.2026.part01.rar"),
            Some(("movie.2026".into(), 1))
        );
        assert_eq!(
            rar_volume_key("Movie.2026.PART12.RAR"),
            Some(("movie.2026".into(), 12))
        );
        assert_eq!(rar_volume_key("Movie.rar"), Some(("movie".into(), 0)));
        assert_eq!(rar_volume_key("Movie.r00"), Some(("movie".into(), 1)));
        assert_eq!(rar_volume_key("Movie.r99"), Some(("movie".into(), 100)));
        assert_eq!(rar_volume_key("Movie.s00"), Some(("movie".into(), 101)));
        assert_eq!(rar_volume_key("Movie.mkv"), None);
    }

    #[test]
    fn sha1_matches_fips_test_vector() {
        let mut s = Sha1::new();
        s.update(b"abc");
        let w = s.finalize_words();
        assert_eq!(
            w,
            [
                0xA999_3E36,
                0x4706_816A,
                0xBA3E_2571,
                0x7850_C26C,
                0x9CD0_D89D
            ]
        );
    }

    #[tokio::test]
    async fn rar5_encrypted_split_with_hp_reorders_seeks_and_ranges() {
        let payload: Vec<u8> = (0..120_003u32)
            .map(|i| (i.wrapping_mul(37) % 251) as u8)
            .collect();
        // Intentionally split at non-16-byte boundaries, just like real WinRAR!
        let vols = build_rar5_volumes(
            "Dir/Pelicula.2026.mkv",
            &payload,
            &[40_005, 81_927],
            Some("Rar5Secret!"),
            true,
        );
        // Shuffle volumes out of order (as happens in obfuscated NZBs): RAR5
        // must reorder them via embedded `volume_number`!
        let shuffled = vec![vols[2].clone(), vols[0].clone(), vols[1].clone()];

        // Missing or wrong password fails cleanly.
        assert!(matches!(
            RarArchive::open(to_slices(shuffled.clone()), None).await,
            Err(SourceError::Unsupported(_))
        ));
        assert!(matches!(
            RarArchive::open(to_slices(shuffled.clone()), Some("wrong")).await,
            Err(SourceError::Unsupported(_))
        ));

        let arc = RarArchive::open(to_slices(shuffled), Some("Rar5Secret!"))
            .await
            .unwrap();
        assert_eq!(arc.entries.len(), 1);
        let entry = &arc.entries[0];
        assert_eq!(entry.name, "Pelicula.2026.mkv");
        assert_eq!(entry.path, vec!["Dir".to_string()]);
        assert_eq!(entry.size, payload.len() as u64);

        assert_eq!(read_all(entry.source.as_ref(), 0).await, payload);
        for off in [
            1u64, 15, 16, 17, 39_990, 40_000, 40_005, 40_016, 81_915, 81_936, 119_980,
        ] {
            assert_eq!(
                read_all(entry.source.as_ref(), off).await,
                payload[off as usize..],
                "RAR5 seek mismatch at {off}"
            );
        }
        for (s, e) in [
            (0u64, 64u64),
            (39_950, 40_050),
            (81_900, 82_000),
            (119_950, 120_500),
        ] {
            let clamped = (e as usize).min(payload.len());
            assert_eq!(
                read_range(entry.source.as_ref(), s, e).await,
                payload[s as usize..clamped],
                "RAR5 open_range mismatch at {s}..{e}"
            );
        }
    }

    #[tokio::test]
    async fn rar4_split_unencrypted_aes128_and_hp_stream_seek_and_range() {
        let payload: Vec<u8> = (0..90_005u32)
            .map(|i| (i.wrapping_mul(19) % 239) as u8)
            .collect();
        for (pw, hp) in [
            (None, false),
            (Some("LegacyRar4Pass"), false),
            (Some("LegacyRar4Pass"), true),
        ] {
            // Non-16-byte-aligned volume splits exercising cross-volume AES-CBC seek IVs.
            let vols = build_rar4_volumes("Classic.mkv", &payload, &[30_007, 61_445], pw, hp);
            if hp {
                assert!(matches!(
                    RarArchive::open(to_slices(vols.clone()), Some("wrong")).await,
                    Err(SourceError::Unsupported(_))
                ));
            }
            let arc = RarArchive::open(to_slices(vols), pw).await.unwrap();
            assert_eq!(arc.entries.len(), 1);
            let src = arc.entries[0].source.as_ref();
            assert_eq!(read_all(src, 0).await, payload);
            assert_eq!(read_all(src, 29_987).await, payload[29_987..]);
            assert_eq!(read_all(src, 30_016).await, payload[30_016..]);
            assert_eq!(
                read_range(src, 61_400, 61_500).await,
                payload[61_400..61_500]
            );
        }
    }

    fn decode_hex(s: &str) -> Vec<u8> {
        s.as_bytes()
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| {
                let hi = (c[0] as char).to_digit(16).unwrap() as u8;
                let lo = (c[1] as char).to_digit(16).unwrap() as u8;
                (hi << 4) | lo
            })
            .collect()
    }

    /// Real archives generated by official `RAR 7.13 x64` (`-ma5 -m0 -v700b`)
    /// with both `-p` (split encrypted data at non-16B boundary) and `-hp`
    /// (split encrypted headers + data across 3 volumes, fed out-of-order).
    #[tokio::test]
    async fn decodes_real_winrar_713_split_encrypted_and_hp_archives() {
        let expected: Vec<u8> = (0..1203usize)
            .map(|i| ((i * 73 + 19) & 0xFF) as u8)
            .collect();

        let enc_part1 = decode_hex(
            "526172211a0701006de128270b0105070106010180808000bcf80ec15502133cef0504b30920184c462480000008636c69702e6d6b76300100010f51be35fcd35d6ba08d1eb29483e384c1f836829d8537fd90d25ab8c34063ff1cac5eb8ffbf0cf0d797360c0d0a03026f910902f285dd01f55e5ce49daa0e610b0f17ceb76dda8e9cb55789b2d046b96c3c55ca220297282c8569c29a4a083849bf76ef7cf4c45c9097750453c2bf4250d31e6ce2fef0cb40495a46a8cabff1eabd9fbdbd430c1ffab006e3a69f023f50a7b6e81911420a3fc7d328aff086aad2a7fc333fe05be6067d6a85b2421fc30cfec0a4ff6ff7712187fca0480183dc2e3684aca8acc85357d1075c3a6a1cdef7adccb9eb95034f4070b55e08ce850de3a07dca7350d9015ef4473f69e5be3e81b4d19fb24f149d9f0266ee461fe403a412ad655c5f280b6cb6dd19c143526d66edb24fa223cbdbceab86fc16af352a209a9561fa9ec08f7002c6f5941a0f852af2712da415bbd8b8ff7f22ed727cdbaf46b2f3591bec80e5aa65ece13d1fe7ca6400a1c89cb969d5bfc4de042b863f93c3768eb002c359ae6992d460bf36ad39a4500302eeef195062843c5a4cae0d1cb1b924c306c36b0307f6289094327bd448f70061f190cb5f79263882306e556b7551a4defc4bb259e981867df1af4aa408fcef435baa13a6fb19177a093631eeaf16935b4e466788bf317cd4e46ec5adc78bd39aff25ffe6f016d89771aefa77bf296222c30361ace799b3ddb3b5dca1d99799ddac48299117a6be292a1375b51fa552a825e56a03836b284cc18d49736b318516a18389675377cc727730864c1d72744bf79d1d5f8cc0c05d60db69d54f9ff9510c811af40bf1af3a78536d7f65fa8dda38812215b9f3cb5117d32e47d33d14d204069e8a9776f23a63c09b71241f4ca3b9f90dfa72cb7776f9a582cc7bd5b336287418b3f55a667a0548558298e6202b0f389aa7f557f2b853e9b4b90cfe900c99167631d55c02d60c9b9e2548aba31923b42e5ffa3e85982d7cb23f2bc1d8fe7249aacdfe74ee2da56d16c50eefe0071b7605bd37d9c31d5c4e9a5add3db83fe80742e936f77db94f08cddc10237d939a9562aa9f3e19b348876864a030616d38826e7407a77b3bf501fde2e46219c5ba498537eeb5a5fbe0054cd6156b1ac17defa2a83d16f5e7d3fda316e710d47bed328b47512603050401",
        );
        let enc_part2 = decode_hex(
            "526172211a070100a9c2c4ca0c0105070301060101808080006c01016155020b3cd10304b3092058ef830880000008636c69702e6d6b76300100030f51be35fcd35d6ba08d1eb29483e384c1f836829d8537fd90d25ab8c34063ff1cac5eb8ffbf0cf0d797360c0d0a03026f910902f285dd01c0829b439c22c5843882465edcfe1239889feb655c9eae33c10cccd9660c89c16c62f9c1a04a1a594ab69f59895465b315b1300e53593ded17409f383d81658106601ec257e6ab3a960b8016e026c045aadbe6833c14580e5db981a2dd5755e9da88923103bcf531e7f2122afb9c7a016ccc2de95ba5bbad89dc276e3ca26fc3265192d69a63fa6eb2abe9948c828b0189a0f73f3c28d3f6312e2206993759ad3cea655defd80dbe71bed3bdb19cd35d2eb7859701c14f035cdc2a95aaf02470438675ebe1cb341378fccdbfeb52d315995a2fe19b569a6ed84f0a008f9a101e1e064080b0b23084c40f596cc693f16b05ab91db0bb52108d0191b2e79e46851cf9b6a478ee3b75ced3b0bbf7e4ec273110078d255de4fe78346820c19c0552570ff6517bef13dac2c718c9689f7cdc570913617699fd451c0255a34e81ef107282f916f037debd5d3b8992bc95f019162a616d4d3d682efdf035a150539f5a6c93b8e566fc8711cbd54c7c401156d8158c4c31557aa7cb23d9f215277f435294bf5fba543cee03436f45723259c18fe9488ef6b464f753ec437cd8b5dec80d60313946de3c14b7cb1ed183accd6bc81bc437bfd2c7fde7e98182b547834c916c25e90dc6eee65079844d46b0b4288850f1d77565103050400",
        );

        let enc_arc = RarArchive::open(
            to_slices(vec![enc_part2.clone(), enc_part1.clone()]),
            Some("Rar5Test!"),
        )
        .await
        .unwrap();
        assert_eq!(enc_arc.entries.len(), 1);
        assert_eq!(enc_arc.entries[0].name, "clip.mkv");
        assert_eq!(enc_arc.entries[0].size, expected.len() as u64);
        assert_eq!(
            read_all(enc_arc.entries[0].source.as_ref(), 0).await,
            expected
        );
        assert_eq!(
            read_range(enc_arc.entries[0].source.as_ref(), 740, 820).await,
            expected[740..820]
        );

        let hp_part1 = decode_hex(
            "526172211a070100d75cc87821040000010f8e5e06bb9d13856754529dc5953b7482f049472fd998d28ccae5ec1a4aa44c6401d64393183ff96dc17dd8c78c039e6997902d2ee1d610af91c8d717b66d223648f563a7dac79a5883d4df9eb677a505363671927750a4b39327b6645f83a0c28a5434b0fc9b7f69b1054a28d41a1a34e20e6de851e2d291b58475357c3581bbe820f41b71efe2082afb3dae5db9a4a90c7c4be114c533aa850d4027cf3ffaed6ce301d8e61268bddae8ad49156975a63b593d1fd0f8bd94eada6f1fb941163170c480c064909d90206c1c0f6613b0ea145bc799b8e81b4848473ca4665b4301661ea8bc61978e071cc84ed6382c464f8f91ace59ecfdadc95f400583f0a7e0a599e2387fb8de59e02cad728814eab35905c154c5c53ade38eb84750d14077277bf33f15d824afe1ff8fadb68bfe98756c5889b1c9a1a4e28680508df0ab0a915f77a7d5b7d5e93a29eefbed9c7fdf4690ae17f64148ad4ceb501264e81f38288117aaaee76473cc632e12e90d10eb6a833449c47e2053ffbc62d264d79313e2faeb3c8c3a4c17e61bff9dcce0b8e4dae7ce12485f27fdec60d430605ea916da3552f4b1d0029e4967058336cdb70d47fb5c84a1d13dcf09d98117f4e2c579fa984a7d187cfcb02555ad8fd35bf3fff3b26795b7d870b9f09c321ac2fd204fe248da52b1a08a379f80f214a7459f2b6bfd47ec9fe2e03922d72eee158258f1848fa339ef28e1ad9c671818c591b988812a6a0cc03670e555b46c2eb6d85093dccc3c724173a76f2b1ca1fff41dc8a47ccedfeb4a044692ed2f790b613fbe2e0718bbe315428cee3d8fef212c679c00a1b2e1bb7cb77ad3776173f8fddbdcb4f964e987bccb4563ed188f9ef0a0a30681fb33dfcb4b3dd6438852d27337389a642b88bd760eafb0a73b88b99343711f4a5ed547860e5f4522763fb60d8f2ae94661086f9c6da7f07f28454c0378fd8e2a1b8b7a89dff6c0804388f4b89bf271a31fbe2257a525b9966519a7a0829e5b9abd7ef2ed4b1b5997da023213e0d3a285c5dc4de5",
        );
        let hp_part2 = decode_hex(
            "526172211a070100d75cc87821040000010f8e5e06bb9d13856754529dc5953b7482f049472fd998d28ccae5ec1a40d88e5b13d1a3692e9269aeaa8e0c11cc944d930f3825070518a6175e00eef658199a5eaabdaae7d7bea4b5b2d40f2f8c08a4d101b16eea03e97be3b99488ad9017cf0530428288888700b3a5bc1be9b3fb86d4b2fe3680b5b0ab9b47512a139ae0c649f066cc2c2562f6973ba4ca0a4486bcfe5f07aacf9198a3ca2c5ce0906b1cb8aa342e0d701fd05558443ef6ba0f13a182cbc40be9e1fe1dc10f244ee9d9a260b3d33c67bef7d899daa676faad8e979593b5a4f2b503585a9a1d90efc4342817042a40dbe81b23c211a91f9cff6524df994ec06432e4939cd731fe4e659490dca41ea60be31b139adc9118f3ab3125eac0e3846ffb11225bc8f393973f1129e3e0078fedc99a38aee149e57dc96e3d9fc01a32b2f95916a8c6136f514188739cf6efbbcfe23bb09a4d11afb2329154c47a9ef1a3030164448fd3c2e5a4b80a84eeb4fe3c7e9ab49b78624e890c3caaf0b26419e01708b490e2bf744d501de4f12c238c155b9ccfa3496f078ae9bac702fb79b395b2e4dfbb84dff18724cf1dd92657fa16bfe9c23aa29fd99e9aecb6993a831795ef885a04bce8b361b84b575d3fd0457fff49ecbb23a9f944d80360bfe14b70b8fc1b7b364faf9c99439867434cc5e63f52817dec1accc5e5204387ef9345bb670ba69eb514649abc115e7b3b7b18bfcf0bd01c9eac33c227412933c1ca57728d62b0fe4474e30acba89dfee50045cb89505feb2280320d8f3883ab8a51ba2c9e6c9f6fd2f5d89e6f02d9d2d776f0d3a2dc35ab29f02c7868e1291d5c2169975a8f56afefcbd98f8553b2281790230699653ef43fbba18f1bb6bc3a505bc1fa72c1e5e9178a4753c36debb637505a03a391bcb90e044b66ec082caf087a577970977ef5877bf26d5761b590de7e7ad3cea1a43f3143b44580d5573710acc5ac65bed0e002b42df833756c14101df5a6a96cc33d0a383718f73d0b87e352458c0fbb4c1de85ee0203e8ef4ef8cff7eea9de2",
        );
        let hp_part3 = decode_hex(
            "526172211a070100d75cc87821040000010f8e5e06bb9d13856754529dc5953b7482f049472fd998d28ccae5ec1a52ec6351fc1ca18bbbec8ceef5d0b370744812f6823159ebb86f494f8970792f63f3e0cbc8ccb29f3170a9fd789be4bbbd4467762428c22f6bbd84bd8f7dee716526fa19dbd4f468ec9a770e56e8a5d331c0b44f056ce48ec84283de9861743f9a8eacbd32bcb0def91ade258efdff75694082e8e3cae06552c25bb4cd5ce8cd55b00d0b37f82b4072e3e098e2775a6a36996059748db6bc9487412ea26fd27af52c909882e9665d3c9f7fcf5bc15fd80d547aa65d887af24a0f0ffa75c6b8940e2d2b65097047aa2bb064e7803f15476574b32ca131c530130b3b83341b3b5e58b3472bd9d9c048108b2f0b93e1655773c4d0cb6bd4617336ef8ddfab8edf4f6f7a9a832894af9c94fcefd055352c9860b1cdce562401e7815eddff5b595afb02d0aad42952f3df0cb144b90b2fe5405134578e8ee58374f4b06bd5259afab3fc6b35ec52edb75338f3309cea952e09f2996dae296730069c6858a2ea19484a",
        );

        let hp_arc = RarArchive::open(
            to_slices(vec![hp_part3, hp_part1, hp_part2]),
            Some("Rar5Hp!"),
        )
        .await
        .unwrap();
        assert_eq!(hp_arc.entries.len(), 1);
        assert_eq!(hp_arc.entries[0].name, "clip.mkv");
        assert_eq!(hp_arc.entries[0].size, expected.len() as u64);
        assert_eq!(
            read_all(hp_arc.entries[0].source.as_ref(), 0).await,
            expected
        );
        assert_eq!(
            read_all(hp_arc.entries[0].source.as_ref(), 499).await,
            expected[499..]
        );
        assert_eq!(
            read_range(hp_arc.entries[0].source.as_ref(), 450, 990).await,
            expected[450..990]
        );
    }
}
