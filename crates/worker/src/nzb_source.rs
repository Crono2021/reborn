//! Streaming byte source for external NZB worker jobs.
//!
//! This source deliberately accepts a parsed NZB file and a configured NNTP
//! server only. It never interprets a hostname from NZB content.

use async_trait::async_trait;
use bytes::Bytes;
use crc32fast::Hasher;
use futures::stream::{self, BoxStream, StreamExt, TryStreamExt};
use reborn_nntp::{NntpConfig, NntpConnection, NntpError};
use reborn_nzb::{NzbFile, Segment};
use reborn_providers::{ByteSource, NameHints, OpenedStream, SourceError, Validators};
use reborn_transfer::ConnectionSplit;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const CHUNK: usize = 64 * 1024;

/// How the articles of an NZB are downloaded: up to `connections` NNTP
/// connections in parallel, each with up to `pipeline` `BODY` commands in
/// flight. With a [`ConnectionSplit`], the number of connections follows
/// `split.download` (shared with the posters of the same account) and
/// `connections` is ignored. At most `connections * pipeline` decoded
/// segments are held in memory ahead of the consumer.
#[derive(Debug, Clone)]
pub struct NzbFetch {
    pub connections: usize,
    pub pipeline: usize,
    pub split: Option<Arc<ConnectionSplit>>,
}

/// `BODY` commands sent ahead on each download connection.
pub const DEFAULT_PIPELINE: usize = 2;

impl NzbFetch {
    /// One connection, one article at a time (the behaviour before D35).
    pub const SEQUENTIAL: NzbFetch = NzbFetch {
        connections: 1,
        pipeline: 1,
        split: None,
    };

    /// Download side of `split`, with the default pipeline depth.
    pub fn with_split(split: Arc<ConnectionSplit>) -> Self {
        Self {
            connections: split.max_download(),
            pipeline: DEFAULT_PIPELINE,
            split: Some(split),
        }
    }

    fn normalized(self) -> Self {
        let connections = match &self.split {
            Some(split) => split.max_download(),
            None => self.connections.clamp(1, 100),
        };
        Self {
            connections,
            pipeline: self.pipeline.clamp(1, 32),
            split: self.split,
        }
    }
}

impl Default for NzbFetch {
    fn default() -> Self {
        Self::SEQUENTIAL
    }
}

/// NNTP-backed source for one already parsed NZB file.
pub struct NzbByteSource {
    config: NntpConfig,
    segments: Arc<Vec<Segment>>,
    size: u64,
    name: String,
    yenc_name: String,
    fetch: NzbFetch,
}

impl NzbByteSource {
    /// Reads the first article for the original size and name. The remaining
    /// articles are read directly by the transfer engine's byte stream.
    pub async fn inspect(
        config: NntpConfig,
        file: NzbFile,
    ) -> Result<(Self, u64, String), SourceError> {
        let mut segments = file.segments;
        segments.sort_by_key(|s| s.number);
        let first = segments
            .first()
            .ok_or_else(|| SourceError::Unexpected("NZB has no segments".into()))?;
        let mut conn = NntpConnection::connect(&config)
            .await
            .map_err(map_nntp_error)?;
        let part = read_part(&mut conn, &config, first).await?;
        conn.quit().await;
        reborn_yenc::validate_name(&part.name)
            .map_err(|_| SourceError::Unexpected("invalid yEnc file name".into()))?;
        if part.offset != 0 || part.data.is_empty() || part.data.len() as u64 > part.file_size {
            return Err(SourceError::Changed);
        }
        let name = quoted_subject_name(&file.subject).unwrap_or_else(|| part.name.clone());
        if name.is_empty()
            || name.len() > 255
            || name.trim() != name
            || name.chars().any(char::is_control)
        {
            return Err(SourceError::Unexpected("invalid NZB file name".into()));
        }
        let size = part.file_size;
        let source = Self {
            config,
            segments: Arc::new(segments),
            size,
            name: name.clone(),
            yenc_name: part.name,
            fetch: NzbFetch::default(),
        };
        Ok((source, size, name))
    }

    /// Sets how many connections and pipelined commands download articles.
    pub fn with_fetch(mut self, fetch: NzbFetch) -> Self {
        self.fetch = fetch.normalized();
        self
    }
}

#[async_trait]
impl ByteSource for NzbByteSource {
    async fn open(&self, offset: u64) -> Result<OpenedStream, SourceError> {
        if offset > self.size {
            return Err(SourceError::Unexpected(
                "NZB offset exceeds file size".into(),
            ));
        }
        // Fail fast (auth, unreachable server) before handing out a stream.
        let pool = Arc::new(ConnPool {
            config: self.config.clone(),
            idle: Mutex::new(Vec::new()),
            open: AtomicUsize::new(0),
            split: self.fetch.split.clone(),
        });
        let first = pool.take().await.map_err(map_nntp_error)?;
        pool.put(first).await;

        // Batches of consecutive segments, fetched by up to `connections`
        // tasks at once; `buffered` hands them out in NZB order.
        let batches: Vec<Vec<Segment>> = self
            .segments
            .chunks(self.fetch.pipeline)
            .map(<[Segment]>::to_vec)
            .collect();
        let fetch_pool = Arc::clone(&pool);
        let parts: BoxStream<'static, Result<reborn_yenc::DecodedPart, SourceError>> =
            stream::iter(batches)
                .map(move |batch| {
                    let pool = Arc::clone(&fetch_pool);
                    async move { fetch_batch(&pool, batch).await }
                })
                .buffered(self.fetch.connections)
                .map_ok(|parts| stream::iter(parts.into_iter().map(Ok)))
                .try_flatten()
                .boxed();

        let state = State {
            parts,
            pool,
            total: self.segments.len(),
            index: 0,
            expected_offset: 0,
            requested_offset: offset,
            size: self.size,
            yenc_name: self.yenc_name.clone(),
            crc: Hasher::new(),
            expected_crc: None,
            pending: None,
        };
        let stream = stream::try_unfold(state, |mut state| async move {
            loop {
                if let Some(mut pending) = state.pending.take() {
                    if pending.len() > CHUNK {
                        let chunk = pending.split_to(CHUNK);
                        state.pending = Some(pending);
                        return Ok(Some((chunk, state)));
                    }
                    return Ok(Some((pending, state)));
                }
                if state.index == state.total {
                    state.pool.quit_all().await;
                    return Ok(None);
                }
                let part = match state.parts.next().await {
                    Some(part) => part?,
                    None => return Err(SourceError::Changed),
                };
                let end = state
                    .expected_offset
                    .checked_add(part.data.len() as u64)
                    .ok_or(SourceError::Changed)?;
                let is_last = state.index + 1 == state.total;
                if part.offset != state.expected_offset
                    || part.file_size != state.size
                    || part.name != state.yenc_name
                    || part.data.is_empty()
                    || end > state.size
                    || is_last != (end == state.size)
                {
                    return Err(SourceError::Changed);
                }
                let part_start = state.expected_offset;
                state.crc.update(&part.data);
                if let Some(crc) = part.file_crc32 {
                    if state.expected_crc.is_some_and(|previous| previous != crc) {
                        return Err(SourceError::Changed);
                    }
                    state.expected_crc = Some(crc);
                }
                if is_last
                    && state
                        .expected_crc
                        .is_some_and(|crc| state.crc.clone().finalize() != crc)
                {
                    return Err(SourceError::Changed);
                }
                state.expected_offset = end;
                state.index += 1;

                let skip = state
                    .requested_offset
                    .saturating_sub(part_start)
                    .min(part.data.len() as u64);
                if skip == part.data.len() as u64 {
                    continue;
                }
                state.pending = Some(Bytes::from(part.data).slice(skip as usize..));
            }
        });
        Ok(OpenedStream {
            stream: Box::pin(stream),
            start_offset: offset,
            validators: Validators {
                size: Some(self.size),
                ..Validators::default()
            },
            range_supported: true,
            name_hints: NameHints {
                content_disposition: Some(self.name.clone()),
                ..NameHints::default()
            },
        })
    }
}

struct State {
    parts: BoxStream<'static, Result<reborn_yenc::DecodedPart, SourceError>>,
    pool: Arc<ConnPool>,
    total: usize,
    index: usize,
    expected_offset: u64,
    requested_offset: u64,
    size: u64,
    yenc_name: String,
    crc: Hasher,
    expected_crc: Option<u32>,
    pending: Option<Bytes>,
}

/// Download connections of one opened stream. Concurrency is bounded by
/// `buffered(connections)` and, with a split, by `split.download`; idle
/// connections beyond the split's current share are closed so the account's
/// limit holds while connections move to the posters.
struct ConnPool {
    config: NntpConfig,
    idle: Mutex<Vec<NntpConnection>>,
    open: AtomicUsize,
    split: Option<Arc<ConnectionSplit>>,
}

impl ConnPool {
    async fn take(&self) -> Result<NntpConnection, NntpError> {
        let idle = self.idle.lock().unwrap().pop();
        match idle {
            Some(conn) => Ok(conn),
            None => {
                let conn = NntpConnection::connect(&self.config).await?;
                self.open.fetch_add(1, Ordering::Relaxed);
                Ok(conn)
            }
        }
    }

    async fn put(&self, conn: NntpConnection) {
        let over = self
            .split
            .as_ref()
            .is_some_and(|s| self.open.load(Ordering::Relaxed) > s.download_connections());
        if over {
            self.open.fetch_sub(1, Ordering::Relaxed);
            conn.quit().await;
        } else {
            self.idle.lock().unwrap().push(conn);
        }
    }

    fn discard(&self) {
        self.open.fetch_sub(1, Ordering::Relaxed);
    }

    async fn quit_all(&self) {
        let conns = std::mem::take(&mut *self.idle.lock().unwrap());
        self.open.fetch_sub(conns.len(), Ordering::Relaxed);
        futures::future::join_all(conns.into_iter().map(NntpConnection::quit)).await;
    }
}

/// Downloads one batch of consecutive segments over a single connection with
/// pipelined `BODY` commands. A dropped connection is replaced and the batch
/// retried; articles the server reports missing get the slower per-article
/// retry of [`NntpConnection::body_with_retries`].
async fn fetch_batch(
    pool: &ConnPool,
    batch: Vec<Segment>,
) -> Result<Vec<reborn_yenc::DecodedPart>, SourceError> {
    const ATTEMPTS: u32 = 3;
    let ids: Vec<&str> = batch.iter().map(|s| s.message_id.as_str()).collect();
    let _slot = match &pool.split {
        Some(split) => Some(split.download.acquire().await),
        None => None,
    };
    let mut attempt = 0;
    loop {
        attempt += 1;
        let mut conn = match pool.take().await {
            Ok(conn) => conn,
            Err(e) if e.is_transient() && attempt < ATTEMPTS => {
                tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt))).await;
                continue;
            }
            Err(e) => return Err(map_nntp_error(e)),
        };
        let bodies = match conn.body_pipelined(&ids).await {
            Ok(bodies) => bodies,
            Err(e) if e.is_transient() && attempt < ATTEMPTS => {
                pool.discard();
                tracing::debug!(error = %e, attempt, "NZB batch failed, retrying on a new connection");
                tokio::time::sleep(Duration::from_millis(500 * u64::from(attempt))).await;
                continue;
            }
            Err(e) => {
                pool.discard();
                return Err(map_nntp_error(e));
            }
        };
        let decoded = async {
            let mut parts = Vec::with_capacity(batch.len());
            for (segment, body) in batch.iter().zip(bodies) {
                let body = match body {
                    Err(NntpError::NotFound) => conn
                        .body_with_retries(&pool.config, &segment.message_id)
                        .await
                        .map_err(map_nntp_error)?,
                    other => other.map_err(map_nntp_error)?,
                };
                parts.push(decode_segment(segment, &body)?);
            }
            Ok::<_, SourceError>(parts)
        }
        .await;
        let parts = match decoded {
            Ok(parts) => parts,
            Err(e) => {
                // The connection may be mid-response: never reuse it.
                pool.discard();
                return Err(e);
            }
        };
        pool.put(conn).await;
        return Ok(parts);
    }
}

fn quoted_subject_name(subject: &str) -> Option<String> {
    let start = subject.find('"')? + 1;
    let end = subject[start..].find('"')? + start;
    let name = &subject[start..end];
    let name = name.trim();
    (!name.is_empty() && !name.chars().any(char::is_control)).then(|| name.to_owned())
}

fn map_nntp_error(e: NntpError) -> SourceError {
    if e.is_account_problem() {
        return SourceError::Auth(reborn_core::redact(&e.to_string()));
    }
    match e {
        NntpError::NotFound => SourceError::Gone("NZB article missing".into()),
        NntpError::Timeout => SourceError::Temporary("NNTP request timed out".into()),
        NntpError::Io(e) => SourceError::Network(reborn_core::redact(&e.to_string())),
        _ => SourceError::Temporary("NNTP request failed".into()),
    }
}

async fn read_part(
    conn: &mut NntpConnection,
    config: &NntpConfig,
    segment: &Segment,
) -> Result<reborn_yenc::DecodedPart, SourceError> {
    let body = conn
        .body_with_retries(config, &segment.message_id)
        .await
        .map_err(map_nntp_error)?;
    decode_segment(segment, &body)
}

fn decode_segment(segment: &Segment, body: &[u8]) -> Result<reborn_yenc::DecodedPart, SourceError> {
    let part = reborn_yenc::decode_part(body)
        .map_err(|e| SourceError::Unexpected(format!("corrupt NZB segment: {e}")))?;
    if part.part.is_some_and(|number| number != segment.number) {
        return Err(SourceError::Changed);
    }
    Ok(part)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::TryStreamExt;
    use reborn_core::Secret;
    use reborn_nntp::Article;
    use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig};
    use reborn_transfer::{
        CheckpointStore, Engine, EngineConfig, FileInput, Limits, Progress, TransferControl,
        transfer_job, verify,
    };

    #[tokio::test]
    async fn retries_an_article_that_becomes_available_after_first_read() {
        let server = MockNntp::start(MockNntpConfig::default()).await;
        let cfg = NntpConfig::new("127.0.0.1", server.addr.port(), false)
            .with_credentials("user", Secret::new("pass"));
        let id = "delayed@mock.example";
        let mut reader = NntpConnection::connect(&cfg).await.unwrap();
        assert!(matches!(reader.body(id).await, Err(NntpError::NotFound)));
        let sender_cfg = cfg.clone();
        let sender = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let mut connection = NntpConnection::connect(&sender_cfg).await.unwrap();
            let article = Article::new(
                "poster@mock.example",
                &["alt.binaries.test".into()],
                "delayed",
                id,
                b"eventually available\r\n".to_vec(),
            )
            .unwrap();
            connection.post(&article).await.unwrap();
            connection.quit().await;
        });
        assert_eq!(
            reader.body_with_retries(&cfg, id).await.unwrap(),
            b"eventually available\r\n"
        );
        sender.await.unwrap();
    }

    #[tokio::test]
    async fn missing_articles_are_a_permanent_failure() {
        let server = MockNntp::start(MockNntpConfig::default()).await;
        let config = NntpConfig::new("127.0.0.1", server.addr.port(), false)
            .with_credentials("user", Secret::new("pass"));
        let file = NzbFile {
            poster: "poster@mock.example".into(),
            date: 1,
            subject: "\"expired.mkv\" yEnc".into(),
            groups: vec!["alt.binaries.test".into()],
            segments: vec![Segment {
                number: 1,
                bytes: 1_000,
                message_id: "expired@mock.example".into(),
            }],
        };
        let Err(e) = NzbByteSource::inspect(config, file).await else {
            panic!("an NZB whose articles are missing must not resolve");
        };
        assert!(matches!(e, SourceError::Gone(_)), "{e:?}");
        assert!(!e.is_transient());
        // The coordinator is told not to requeue it.
        let e = crate::runner::WorkerError::Source(e);
        assert!(e.is_permanent() && !e.is_account_problem());
    }

    #[tokio::test]
    async fn republishes_external_articles_with_new_names_and_identical_bytes() {
        let server = MockNntp::start(MockNntpConfig::default()).await;
        let config = NntpConfig::new("127.0.0.1", server.addr.port(), false)
            .with_credentials("user", Secret::new("pass"));
        let data = b"sample content".repeat(12_000);
        let group = vec!["alt.binaries.test".to_string()];
        let mut connection = NntpConnection::connect(&config).await.unwrap();
        let mut segments = Vec::new();
        const PART: usize = 10_000;
        let parts = data.len().div_ceil(PART);
        for (i, chunk) in data.chunks(PART).enumerate() {
            let id = format!("source-{i}@mock.example");
            let mut body = Vec::new();
            reborn_yenc::encode_part(
                chunk,
                &reborn_yenc::PartHeader {
                    name: "original.mkv",
                    part: i as u32 + 1,
                    total: parts as u32,
                    file_size: data.len() as u64,
                    offset: (i * PART) as u64,
                    file_crc32: (i + 1 == parts).then(|| crc32fast::hash(&data)),
                    line_len: 128,
                },
                &mut body,
            )
            .unwrap();
            segments.push(Segment {
                number: i as u32 + 1,
                bytes: body.len() as u64,
                message_id: id.clone(),
            });
            let article =
                Article::new("poster@mock.example", &group, "original.mkv", &id, body).unwrap();
            connection.post(&article).await.unwrap();
        }
        connection.quit().await;
        let file = NzbFile {
            poster: "poster@mock.example".into(),
            date: 1,
            subject: "\"original.mkv\" yEnc".into(),
            groups: group.clone(),
            segments,
        };
        // Pipelined, parallel download sharing 4 connections with the posters.
        let split = ConnectionSplit::fixed(4, 2);
        let (source, size, name) = NzbByteSource::inspect(config.clone(), file.clone())
            .await
            .unwrap();
        let source = source.with_fetch(NzbFetch {
            connections: 3,
            pipeline: 3,
            split: None,
        });
        let offset = 90_000;
        let opened = source.open(offset as u64).await.unwrap();
        assert_eq!(opened.start_offset, offset as u64);
        let actual: Vec<Bytes> = opened.stream.try_collect().await.unwrap();
        assert_eq!(actual.concat(), data[offset..]);
        let engine = Engine::new(
            EngineConfig {
                newsgroups: group,
                nntp_connections: 4,
                split: Some(Arc::clone(&split)),
                ..EngineConfig::default()
            },
            config.clone(),
            CheckpointStore::open_in_memory().unwrap(),
            Arc::new(Limits::unlimited()),
        )
        .unwrap();
        let result = transfer_job(
            &engine,
            "source-test",
            vec![FileInput {
                file_id: "file-test".into(),
                job_id: "source-test".into(),
                original_name: name.clone(),
                path: Vec::new(),
                file_index: 0,
                file_count: 1,
                size,
                source: Arc::new(source.with_fetch(NzbFetch::with_split(Arc::clone(&split)))),
            }],
            &TransferControl::new(),
            &[Arc::new(Progress::default())],
        )
        .await
        .unwrap();
        assert!(
            server
                .state
                .max_concurrent_connections
                .load(std::sync::atomic::Ordering::SeqCst)
                <= 5,
            "download + posting must stay within the split (+1 for the test's reader)"
        );
        let original = verify::download_file(&config, &file, None).await.unwrap();
        let reposted = verify::download_file(&config, &result.nzb.files[0], None)
            .await
            .unwrap();
        assert_eq!(reposted.sha256, original.sha256);
        assert_ne!(reposted.name, original.name);
        assert_ne!(
            result.nzb.files[0].segments[0].message_id,
            file.segments[0].message_id
        );
    }
}
