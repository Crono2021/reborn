//! Zero-disk streaming unpacker for single-volume and split `.zip` / `.zip.001..NNN`
//! archives fetched from Usenet NZB sources.
//!
//! Reads only the trailing End of Central Directory (ZIP32 or ZIP64 for >4 GiB
//! files), the Central Directory entries, and each entry's 30-byte Local File
//! Header via bounded `ConcatByteSource::read_exact` calls (zero payload bytes
//! downloaded during resolution), then exposes every regular file as a
//! [`ByteSource`]:
//!
//! * **Store (`method = 0`):** O(1) RAM, O(1) random-access seek (`open(offset)`)
//!   and bounded `open_range(start, end)` directly over [`ConcatByteSource`].
//! * **Deflate (`method = 8`):** 0-disk streaming decompression via `flate2`
//!   over bounded 4-slot channels (~256 KiB RAM).

use crate::sevenz::ConcatByteSource;
use async_trait::async_trait;
use bytes::Bytes;
use futures::stream::{self, StreamExt};
use reborn_providers::{ByteSource, NameHints, OpenedStream, SourceError, Validators};
use std::io::{self, Read};
use std::sync::Arc;
use tokio::sync::mpsc;

/// Standard ZIP Local File Header signature (`PK\x03\x04`).
pub const ZIP_LOCAL_MAGIC: [u8; 4] = [0x50, 0x4B, 0x03, 0x04];
const ZIP_CD_SIG: u32 = 0x0201_4B50;
const ZIP_EOCD_SIG: u32 = 0x0605_4B50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4B50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4B50;

/// Maximum trailing window scanned for EOCD (22-byte EOCD + 65535-byte max comment + ZIP64 locator).
const MAX_EOCD_TAIL: usize = 65_535 + 22 + 20;
/// Cap on Central Directory bytes read into RAM.
const MAX_CD_BYTES: usize = 16 * 1024 * 1024;
/// Streaming decompression output chunk size.
const DECOMPRESS_CHUNK: usize = 64 * 1024;

/// Parses a split ZIP volume filename (`Movie.zip.001` -> `("movie.zip", 1)`).
pub fn split_zip_volume(name: &str) -> Option<(String, u32)> {
    let lower = name.trim().to_ascii_lowercase();
    let (base, ext) = lower.rsplit_once('.')?;
    if !base.ends_with(".zip") {
        return None;
    }
    if ext.is_empty() || ext.len() > 4 || !ext.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u32 = ext.parse().ok()?;
    if num == 0 {
        return None;
    }
    Some((base.to_string(), num))
}

/// True when `name` or leading magic bytes identify a single-file ZIP archive.
pub fn is_zip_archive(name: &str, head_bytes: &[u8]) -> bool {
    if head_bytes.starts_with(&ZIP_LOCAL_MAGIC) {
        return true;
    }
    name.trim().to_ascii_lowercase().ends_with(".zip")
}

/// One extracted regular file exposed by [`ZipArchive`].
pub struct ZipEntry {
    pub name: String,
    pub path: Vec<String>,
    pub size: u64,
    pub source: Arc<dyn ByteSource>,
}

/// Parsed single- or split-volume ZIP/ZIP64 archive exposing streamable
/// [`ByteSource`]s for its regular files.
pub struct ZipArchive {
    pub entries: Vec<ZipEntry>,
}

struct CentralEntry {
    raw_name: String,
    method: u16,
    flags: u16,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

impl ZipArchive {
    /// Parses the Central Directory (ZIP32 or ZIP64) from the tail of `backing`
    /// without downloading payloads and returns streamable [`ByteSource`]s for
    /// every non-empty regular file.
    pub async fn open(backing: Arc<ConcatByteSource>) -> Result<Self, SourceError> {
        let total_size = backing.total_size();
        if total_size < 22 {
            return Err(SourceError::Unsupported(
                "file is too small to be a valid ZIP archive".into(),
            ));
        }

        let tail_len = (total_size as usize).min(MAX_EOCD_TAIL);
        let tail_start = total_size - tail_len as u64;
        let tail = backing.read_exact(tail_start, tail_len).await?;

        let eocd_rel = find_eocd(&tail).ok_or_else(|| {
            SourceError::Unsupported("missing ZIP End of Central Directory record".into())
        })?;
        let eocd = &tail[eocd_rel..];
        let mut cd_size = u64::from(le32(eocd, 12));
        let mut cd_offset = u64::from(le32(eocd, 16));

        // ZIP64 End of Central Directory Locator sits 20 bytes immediately before EOCD.
        if (cd_size == u64::from(u32::MAX) || cd_offset == u64::from(u32::MAX))
            && eocd_rel >= 20
            && le32(&tail[eocd_rel - 20..], 0) == ZIP64_LOCATOR_SIG
        {
            let loc = &tail[eocd_rel - 20..eocd_rel];
            let z64_eocd_off = le64(loc, 8);
            if z64_eocd_off.saturating_add(56) <= total_size {
                let z64 = backing.read_exact(z64_eocd_off, 56).await?;
                if le32(&z64, 0) != ZIP64_EOCD_SIG {
                    return Err(SourceError::Unsupported(
                        "invalid ZIP64 End of Central Directory signature".into(),
                    ));
                }
                cd_size = le64(&z64, 40);
                cd_offset = le64(&z64, 48);
            }
        }

        if cd_size > MAX_CD_BYTES as u64 || cd_offset.saturating_add(cd_size) > total_size {
            return Err(SourceError::Unsupported(
                "ZIP Central Directory exceeds archive bounds or safety limit".into(),
            ));
        }

        let cd_bytes = backing.read_exact(cd_offset, cd_size as usize).await?;
        let cd_entries = parse_central_directory(&cd_bytes)?;

        let mut entries = Vec::new();
        for ce in cd_entries {
            if ce.raw_name.ends_with('/')
                || ce.raw_name.ends_with('\\')
                || ce.uncompressed_size == 0
            {
                continue;
            }
            if ce.flags & 0x0001 != 0 {
                return Err(SourceError::Unsupported(format!(
                    "encrypted ZIP entry '{}' is not supported",
                    ce.raw_name
                )));
            }
            if !matches!(ce.method, 0 | 8) {
                return Err(SourceError::Unsupported(format!(
                    "unsupported ZIP compression method {} for '{}'",
                    ce.method, ce.raw_name
                )));
            }

            // Read the 30-byte Local File Header to compute exact payload offset
            // (local extra field length often differs from the Central Directory).
            if ce.local_header_offset.saturating_add(30) > total_size {
                return Err(SourceError::Unexpected(
                    "ZIP local header exceeds archive bounds".into(),
                ));
            }
            let lfh = backing.read_exact(ce.local_header_offset, 30).await?;
            if lfh[..4] != ZIP_LOCAL_MAGIC {
                return Err(SourceError::Unexpected(
                    "invalid ZIP Local File Header signature".into(),
                ));
            }
            let local_name_len = u64::from(le16(&lfh, 26));
            let local_extra_len = u64::from(le16(&lfh, 28));
            let data_offset = ce
                .local_header_offset
                .checked_add(30)
                .and_then(|v| v.checked_add(local_name_len))
                .and_then(|v| v.checked_add(local_extra_len))
                .ok_or_else(|| SourceError::Unexpected("ZIP data offset overflow".into()))?;
            if data_offset.saturating_add(ce.compressed_size) > total_size {
                return Err(SourceError::Unexpected(
                    "ZIP entry data exceeds archive bounds".into(),
                ));
            }

            let (path, name) = split_archive_path(&ce.raw_name);
            if name.is_empty() {
                continue;
            }
            let source: Arc<dyn ByteSource> = Arc::new(ZipEntrySource {
                name: name.clone(),
                backing: Arc::clone(&backing),
                data_offset,
                compressed_size: ce.compressed_size,
                uncompressed_size: ce.uncompressed_size,
                method: ce.method,
            });
            entries.push(ZipEntry {
                name,
                path,
                size: ce.uncompressed_size,
                source,
            });
        }

        if entries.is_empty() {
            return Err(SourceError::Unsupported(
                "ZIP archive contains no extractable files".into(),
            ));
        }
        Ok(ZipArchive { entries })
    }
}

fn find_eocd(tail: &[u8]) -> Option<usize> {
    if tail.len() < 22 {
        return None;
    }
    for i in (0..=tail.len() - 22).rev() {
        if le32(tail, i) == ZIP_EOCD_SIG {
            let comment_len = usize::from(le16(tail, i + 20));
            if i + 22 + comment_len == tail.len() {
                return Some(i);
            }
        }
    }
    None
}

fn parse_central_directory(cd: &[u8]) -> Result<Vec<CentralEntry>, SourceError> {
    let mut entries = Vec::new();
    let mut pos = 0usize;
    while pos + 46 <= cd.len() {
        if le32(cd, pos) != ZIP_CD_SIG {
            break;
        }
        let flags = le16(cd, pos + 8);
        let method = le16(cd, pos + 10);
        let mut comp_size = u64::from(le32(cd, pos + 20));
        let mut uncomp_size = u64::from(le32(cd, pos + 24));
        let name_len = usize::from(le16(cd, pos + 28));
        let extra_len = usize::from(le16(cd, pos + 30));
        let comment_len = usize::from(le16(cd, pos + 32));
        let mut local_off = u64::from(le32(cd, pos + 42));

        let name_start = pos + 46;
        let extra_start = name_start + name_len;
        let next = extra_start + extra_len + comment_len;
        if next > cd.len() {
            return Err(SourceError::Unexpected(
                "truncated ZIP Central Directory entry".into(),
            ));
        }

        let raw_name = String::from_utf8_lossy(&cd[name_start..extra_start]).into_owned();

        // Parse ZIP64 Extended Information Extra Field (`0x0001`) if any 32-bit
        // field carries the `0xFFFF_FFFF` sentinel.
        if uncomp_size == u64::from(u32::MAX)
            || comp_size == u64::from(u32::MAX)
            || local_off == u64::from(u32::MAX)
        {
            let extra = &cd[extra_start..extra_start + extra_len];
            let mut ep = 0usize;
            while ep + 4 <= extra.len() {
                let id = le16(extra, ep);
                let sz = usize::from(le16(extra, ep + 2));
                ep += 4;
                if ep + sz > extra.len() {
                    break;
                }
                if id == 0x0001 {
                    let mut p = ep;
                    if uncomp_size == u64::from(u32::MAX) && p + 8 <= ep + sz {
                        uncomp_size = le64(extra, p);
                        p += 8;
                    }
                    if comp_size == u64::from(u32::MAX) && p + 8 <= ep + sz {
                        comp_size = le64(extra, p);
                        p += 8;
                    }
                    if local_off == u64::from(u32::MAX) && p + 8 <= ep + sz {
                        local_off = le64(extra, p);
                    }
                    break;
                }
                ep += sz;
            }
        }

        entries.push(CentralEntry {
            raw_name,
            method,
            flags,
            compressed_size: comp_size,
            uncompressed_size: uncomp_size,
            local_header_offset: local_off,
        });
        pos = next;
    }
    Ok(entries)
}

// ------------------------------------------------ Streaming ByteSource --

struct ZipEntrySource {
    name: String,
    backing: Arc<ConcatByteSource>,
    data_offset: u64,
    compressed_size: u64,
    uncompressed_size: u64,
    method: u16,
}

#[async_trait]
impl ByteSource for ZipEntrySource {
    async fn open(&self, offset: u64) -> Result<OpenedStream, SourceError> {
        if offset > self.uncompressed_size {
            return Err(SourceError::Unexpected(
                "ZIP entry offset exceeds file size".into(),
            ));
        }
        let validators = Validators {
            size: Some(self.uncompressed_size),
            ..Default::default()
        };
        let name_hints = NameHints {
            content_disposition: Some(self.name.clone()),
            ..Default::default()
        };
        if offset == self.uncompressed_size {
            return Ok(OpenedStream {
                stream: stream::empty().boxed(),
                start_offset: offset,
                validators,
                range_supported: self.method == 0,
                name_hints,
            });
        }

        if self.method == 0 {
            let abs_start = self
                .data_offset
                .checked_add(offset)
                .ok_or_else(|| SourceError::Unexpected("ZIP offset overflow".into()))?;
            let remaining = self.uncompressed_size - offset;
            let opened = self.backing.open(abs_start).await?;
            let skip = abs_start.saturating_sub(opened.start_offset);
            return Ok(OpenedStream {
                stream: take_bounded_stream(opened.stream, skip, remaining).boxed(),
                start_offset: offset,
                validators,
                range_supported: true,
                name_hints,
            });
        }

        // Deflate (`method == 8`): streaming forward decompression from byte 0
        // over bounded channels (0 disk, ~256 KiB RAM).
        let opened = self.backing.open(self.data_offset).await?;
        let skip_in = self.data_offset.saturating_sub(opened.start_offset);
        let mut packed_stream =
            take_bounded_stream(opened.stream, skip_in, self.compressed_size).boxed();

        let (in_tx, in_rx) = mpsc::channel::<Result<Bytes, SourceError>>(4);
        let (out_tx, out_rx) = mpsc::channel::<Result<Bytes, SourceError>>(4);

        tokio::spawn(async move {
            while let Some(item) = packed_stream.next().await {
                if in_tx.send(item).await.is_err() {
                    break;
                }
            }
        });

        let expected_size = self.uncompressed_size;
        tokio::task::spawn_blocking(move || {
            let res = run_deflate_stream(ChannelReader::new(in_rx), expected_size, &out_tx);
            if let Err(e) = res {
                let _ = out_tx.blocking_send(Err(e));
            }
        });

        let out_stream = stream::unfold(out_rx, |mut rx| async move {
            rx.recv().await.map(|item| (item, rx))
        });
        Ok(OpenedStream {
            stream: out_stream.boxed(),
            start_offset: 0,
            validators,
            range_supported: false,
            name_hints,
        })
    }

    async fn open_range(&self, start: u64, end: u64) -> Result<OpenedStream, SourceError> {
        if start > self.uncompressed_size {
            return Err(SourceError::Unexpected(
                "ZIP entry offset exceeds file size".into(),
            ));
        }
        if self.method != 0 {
            return self.open(start).await;
        }
        let end = end.min(self.uncompressed_size);
        let validators = Validators {
            size: Some(self.uncompressed_size),
            ..Default::default()
        };
        let name_hints = NameHints {
            content_disposition: Some(self.name.clone()),
            ..Default::default()
        };
        if start >= end {
            return Ok(OpenedStream {
                stream: stream::empty().boxed(),
                start_offset: start,
                validators,
                range_supported: true,
                name_hints,
            });
        }
        let wanted = end - start;
        let abs_start = self
            .data_offset
            .checked_add(start)
            .ok_or_else(|| SourceError::Unexpected("ZIP range offset overflow".into()))?;
        let abs_end = abs_start
            .checked_add(wanted)
            .ok_or_else(|| SourceError::Unexpected("ZIP range end overflow".into()))?;
        let opened = self.backing.open_range(abs_start, abs_end).await?;
        let skip = abs_start.saturating_sub(opened.start_offset);
        Ok(OpenedStream {
            stream: take_bounded_stream(opened.stream, skip, wanted).boxed(),
            start_offset: start,
            validators,
            range_supported: true,
            name_hints,
        })
    }
}

struct ChannelReader {
    rx: mpsc::Receiver<Result<Bytes, SourceError>>,
    cur: Bytes,
}

impl ChannelReader {
    fn new(rx: mpsc::Receiver<Result<Bytes, SourceError>>) -> Self {
        Self {
            rx,
            cur: Bytes::new(),
        }
    }
}

impl Read for ChannelReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        while self.cur.is_empty() {
            match self.rx.blocking_recv() {
                Some(Ok(chunk)) => self.cur = chunk,
                Some(Err(e)) => return Err(io::Error::other(e.to_string())),
                None => return Ok(0),
            }
        }
        let n = buf.len().min(self.cur.len());
        buf[..n].copy_from_slice(&self.cur[..n]);
        self.cur = self.cur.slice(n..);
        Ok(n)
    }
}

fn run_deflate_stream<R: Read>(
    reader: R,
    expected_size: u64,
    out_tx: &mpsc::Sender<Result<Bytes, SourceError>>,
) -> Result<(), SourceError> {
    let mut decoder = flate2::read::DeflateDecoder::new(reader);
    let mut buf = vec![0u8; DECOMPRESS_CHUNK];
    let mut produced = 0u64;
    loop {
        if produced >= expected_size {
            break;
        }
        let want = ((expected_size - produced) as usize).min(buf.len());
        let n = decoder
            .read(&mut buf[..want])
            .map_err(|e| SourceError::Unexpected(format!("ZIP deflate error: {e}")))?;
        if n == 0 {
            return Err(SourceError::Changed);
        }
        produced += n as u64;
        if out_tx
            .blocking_send(Ok(Bytes::copy_from_slice(&buf[..n])))
            .is_err()
        {
            break;
        }
    }
    Ok(())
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

fn le16(b: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([b[off], b[off + 1]])
}

fn le32(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
}

fn le64(b: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(b[off..off + 8].try_into().unwrap())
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
    use crate::sevenz::VolumeSlice;
    use flate2::Compression;
    use flate2::write::DeflateEncoder;
    use futures::TryStreamExt;
    use std::io::Write;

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

    fn build_zip(entries: &[(&str, &[u8], u16)], force_zip64: bool) -> Vec<u8> {
        let mut out = Vec::new();
        let mut cd = Vec::new();
        for &(name, plain, method) in entries {
            let local_off = out.len() as u64;
            let packed = if method == 8 {
                let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
                enc.write_all(plain).unwrap();
                enc.finish().unwrap()
            } else {
                plain.to_vec()
            };
            let crc = crc32fast::hash(plain);

            // Local File Header
            out.extend_from_slice(&ZIP_LOCAL_MAGIC);
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // time
            out.extend_from_slice(&0u16.to_le_bytes()); // date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            out.extend_from_slice(&(plain.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&4u16.to_le_bytes()); // dummy 4-byte local extra
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(b"EXTR");
            out.extend_from_slice(&packed);

            // Central Directory Entry
            let extra = if force_zip64 {
                let mut ex = Vec::new();
                ex.extend_from_slice(&0x0001u16.to_le_bytes());
                ex.extend_from_slice(&24u16.to_le_bytes());
                ex.extend_from_slice(&(plain.len() as u64).to_le_bytes());
                ex.extend_from_slice(&(packed.len() as u64).to_le_bytes());
                ex.extend_from_slice(&local_off.to_le_bytes());
                ex
            } else {
                Vec::new()
            };
            cd.extend_from_slice(&ZIP_CD_SIG.to_le_bytes());
            cd.extend_from_slice(&45u16.to_le_bytes());
            cd.extend_from_slice(&45u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&method.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes());
            cd.extend_from_slice(&crc.to_le_bytes());
            cd.extend_from_slice(
                &(if force_zip64 {
                    u32::MAX
                } else {
                    packed.len() as u32
                })
                .to_le_bytes(),
            );
            cd.extend_from_slice(
                &(if force_zip64 {
                    u32::MAX
                } else {
                    plain.len() as u32
                })
                .to_le_bytes(),
            );
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&(extra.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment len
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk
            cd.extend_from_slice(&0u16.to_le_bytes()); // int attr
            cd.extend_from_slice(&0u32.to_le_bytes()); // ext attr
            cd.extend_from_slice(
                &(if force_zip64 {
                    u32::MAX
                } else {
                    local_off as u32
                })
                .to_le_bytes(),
            );
            cd.extend_from_slice(name.as_bytes());
            cd.extend_from_slice(&extra);
        }

        let cd_offset = out.len() as u64;
        let cd_size = cd.len() as u64;
        out.extend_from_slice(&cd);

        if force_zip64 {
            let z64_off = out.len() as u64;
            out.extend_from_slice(&ZIP64_EOCD_SIG.to_le_bytes());
            out.extend_from_slice(&44u64.to_le_bytes());
            out.extend_from_slice(&45u16.to_le_bytes());
            out.extend_from_slice(&45u16.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
            out.extend_from_slice(&(entries.len() as u64).to_le_bytes());
            out.extend_from_slice(&cd_size.to_le_bytes());
            out.extend_from_slice(&cd_offset.to_le_bytes());

            out.extend_from_slice(&ZIP64_LOCATOR_SIG.to_le_bytes());
            out.extend_from_slice(&0u32.to_le_bytes());
            out.extend_from_slice(&z64_off.to_le_bytes());
            out.extend_from_slice(&1u32.to_le_bytes());
        }

        out.extend_from_slice(&ZIP_EOCD_SIG.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        out.extend_from_slice(
            &(if force_zip64 {
                u32::MAX
            } else {
                cd_size as u32
            })
            .to_le_bytes(),
        );
        out.extend_from_slice(
            &(if force_zip64 {
                u32::MAX
            } else {
                cd_offset as u32
            })
            .to_le_bytes(),
        );
        out.extend_from_slice(&0u16.to_le_bytes());
        out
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
    fn split_zip_volume_parses_cleanly() {
        assert_eq!(
            split_zip_volume("Release.2026.zip.001"),
            Some(("release.2026.zip".into(), 1))
        );
        assert_eq!(
            split_zip_volume("Release.ZIP.012"),
            Some(("release.zip".into(), 12))
        );
        assert_eq!(split_zip_volume("Release.zip.000"), None);
        assert_eq!(split_zip_volume("Release.zip"), None);
    }

    #[tokio::test]
    async fn split_zip_and_zip64_stream_store_deflate_and_range() {
        let movie: Vec<u8> = (0..110_000u32)
            .map(|i| (i.wrapping_mul(41) % 251) as u8)
            .collect();
        let subs = b"1\n00:00:01,000 --> 00:00:04,000\nHola Reborn!\n\n".repeat(400);

        for force_zip64 in [false, true] {
            let zip_bytes = build_zip(
                &[
                    ("Pack/Movie.2026.mkv", &movie, 0),
                    ("Pack/Spanish.srt", &subs, 8),
                ],
                force_zip64,
            );
            let cut = zip_bytes.len() / 2;
            let v1 = zip_bytes[..cut].to_vec();
            let v2 = zip_bytes[cut..].to_vec();
            let concat = Arc::new(
                ConcatByteSource::new(vec![
                    VolumeSlice {
                        head_cache: v1[..v1.len().min(64)].to_vec(),
                        size: v1.len() as u64,
                        source: Arc::new(MemSource(v1)),
                        nzb: None,
                        offset: 0,
                    },
                    VolumeSlice {
                        head_cache: Vec::new(),
                        size: v2.len() as u64,
                        source: Arc::new(MemSource(v2)),
                        nzb: None,
                        offset: 0,
                    },
                ])
                .unwrap(),
            );

            let arc = ZipArchive::open(concat).await.unwrap();
            assert_eq!(arc.entries.len(), 2);
            assert_eq!(arc.entries[0].name, "Movie.2026.mkv");
            assert_eq!(arc.entries[0].path, vec!["Pack".to_string()]);
            assert_eq!(read_all(arc.entries[0].source.as_ref(), 0).await, movie);
            assert_eq!(
                read_all(arc.entries[0].source.as_ref(), 55_000).await,
                movie[55_000..]
            );
            assert_eq!(
                read_range(arc.entries[0].source.as_ref(), 54_900, 55_150).await,
                movie[54_900..55_150]
            );

            assert_eq!(arc.entries[1].name, "Spanish.srt");
            assert_eq!(read_all(arc.entries[1].source.as_ref(), 0).await, subs);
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

    /// Real ZIP archive produced by Python's stdlib `zipfile` module containing
    /// one Deflate entry (`Dir/hello.txt`) and one Store entry (`Dir/store.bin`).
    #[tokio::test]
    async fn decodes_real_python_zipfile_store_and_deflate_fixture() {
        let raw = decode_hex(
            "504b03041400000008004e1a875d369277cc2b000000680100000d0000004469722f68656c6c6f2e747874f348cdc9c957482bcacf55c84f4bcb4cce4ccc5108a82cc9c8cf53a8ca2c48cbcc495554f0185543b11a00504b03041400000000004e1a875d03a239d5a0000000a00000000d0000004469722f73746f72652e62696e5241575f53544f52455f303132333435363738395241575f53544f52455f303132333435363738395241575f53544f52455f303132333435363738395241575f53544f52455f303132333435363738395241575f53544f52455f303132333435363738395241575f53544f52455f303132333435363738395241575f53544f52455f303132333435363738395241575f53544f52455f30313233343536373839504b010214001400000008004e1a875d369277cc2b000000680100000d00000000000000000000008001000000004469722f68656c6c6f2e747874504b010214001400000000004e1a875d03a239d5a0000000a00000000d00000000000000000000008001560000004469722f73746f72652e62696e504b0506000000000200020076000000210100000000",
        );
        let concat = Arc::new(
            ConcatByteSource::new(vec![VolumeSlice {
                head_cache: raw[..raw.len().min(64)].to_vec(),
                size: raw.len() as u64,
                source: Arc::new(MemSource(raw)),
                nzb: None,
                offset: 0,
            }])
            .unwrap(),
        );
        let arc = ZipArchive::open(concat).await.unwrap();
        assert_eq!(arc.entries.len(), 2);
        assert_eq!(arc.entries[0].name, "hello.txt");
        assert_eq!(arc.entries[0].path, vec!["Dir".to_string()]);
        assert_eq!(
            read_all(arc.entries[0].source.as_ref(), 0).await,
            b"Hello from official Python zipfile! ".repeat(10)
        );
        assert_eq!(arc.entries[1].name, "store.bin");
        assert_eq!(arc.entries[1].path, vec!["Dir".to_string()]);
        assert_eq!(
            read_all(arc.entries[1].source.as_ref(), 0).await,
            b"RAW_STORE_0123456789".repeat(8)
        );
        assert_eq!(
            read_range(arc.entries[1].source.as_ref(), 20, 40).await,
            b"RAW_STORE_0123456789"
        );
    }
}
