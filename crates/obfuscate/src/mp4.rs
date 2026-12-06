//! Safe, exact-length, in-place streaming ISO BMFF (MP4 / M4V / M4A / MOV)
//! metadata sanitizer.
//!
//! Strips identifying container metadata that `ffprobe`, MediaInfo and header
//! scanners read while keeping **every video, audio, subtitle track (`mdia`),
//! sample/seek table (`stbl`/`stco`/`co64`), chapter atom (`chpl`), `mvhd`
//! duration, and `mdat` payload bit-for-bit untouched**:
//!
//! * Rewrites identifying metadata boxes (`meta`, QuickTime/iTunes `©xxx`,
//!   `XMP_`, `titl`, `dscp`, `cprt`, `auth`, `perf`, `gnre`, `yrrc`, `albm`,
//!   `kywd`, `loci`, `tags`, `desc`, `ldes`, and movie-level `name`) inside
//!   top-level, `moov`, `moov/udta`, `trak`, and `trak/udta` **in-place** to
//!   exact-length ISO BMFF `free` boxes with zero-filled payloads.
//! * Preserves `ftyp`, `mvhd`, `tkhd`, `mdia` (codecs, language codes, handler
//!   track names, sample tables, `stco`/`co64`), `chpl` chapters, track-level
//!   `udta/name`, and `mdat` bit-for-bit.
//! * Works in **O(1) RAM** (~200 bytes) regardless of `moov` or `mdat` size,
//!   whether `moov` is at the start (`faststart`) or at the end of a multi-GB
//!   file (including 64-bit `largesize` boxes).
//! * Total output byte length always equals total input byte length so every
//!   `stco`/`co64` offset stays valid and direct NNTP streaming works without
//!   remuxing or client-side decryption.
//! * Non-MP4/MOV files or malformed structures fall back cleanly to passthrough
//!   without modifying a single byte.

/// Maximum size we accept for the leading `ftyp` box.
const MAX_FTYP_BYTES: u64 = 64 * 1024;

/// Summary of what [`Mp4Sanitizer`] touched while streaming a file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Mp4SanitizeStats {
    pub detected_mp4: bool,
    pub boxes_cleared: usize,
    pub bytes_cleared: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Root,
    Moov,
    Trak,
    MoovUdta,
    TrakUdta,
}

#[derive(Debug, Clone, Copy)]
struct Frame {
    kind: ScopeKind,
    /// Bytes remaining in this container AFTER the currently active child box
    /// (or total remaining bytes when reading the next child header). `None`
    /// means unbounded (extends to EOF).
    remaining: Option<u64>,
}

enum State {
    /// Reading the opening `ftyp` box header (8 bytes, or 16 if `size32 == 1`).
    DetectFtyp { hdr: Vec<u8> },
    /// Verifying the 4-byte `major_brand` inside `ftyp` while emitting it
    /// verbatim, then skipping the rest of `ftyp`.
    CheckFtypBrand { brand: Vec<u8>, remaining: u64 },
    /// Reading the next child box header inside the top frame of `stack`.
    ReadHeader { hdr: Vec<u8> },
    /// Passing through an unmodified byte region (e.g. `mdat`, `mdia`, `mvhd`,
    /// `chpl`, or trailing bytes of an aborted container). Eligible for
    /// zero-copy [`Mp4Sanitizer::try_advance_passthrough`].
    SkipBytes { remaining: u64 },
    /// Zero-filling the payload of a box whose 4-byte type was rewritten to
    /// `free`. `None` means zero-fill to EOF (top-level `size32 == 0`).
    ZeroBytes { remaining: Option<u64> },
    /// Unmodified passthrough until EOF. Eligible for zero-copy
    /// [`Mp4Sanitizer::try_advance_passthrough`].
    Passthrough,
}

enum BoxAction {
    Descend(ScopeKind),
    Scrub,
    Skip,
}

/// Streaming, exact-length ISO BMFF (MP4 / M4V / M4A / MOV) metadata sanitizer.
///
/// Feed bytes in arbitrary chunk sizes via [`push`](Self::push) and flush any
/// trailing buffered header bytes with [`finish`](Self::finish). The total
/// output length is guaranteed to equal the total input length.
pub struct Mp4Sanitizer {
    stack: Vec<Frame>,
    state: State,
    stats: Mp4SanitizeStats,
}

impl Default for Mp4Sanitizer {
    fn default() -> Self {
        Self::new()
    }
}

impl Mp4Sanitizer {
    pub fn new() -> Self {
        Self {
            stack: vec![Frame {
                kind: ScopeKind::Root,
                remaining: None,
            }],
            state: State::DetectFtyp {
                hdr: Vec::with_capacity(16),
            },
            stats: Mp4SanitizeStats::default(),
        }
    }

    pub fn stats(&self) -> Mp4SanitizeStats {
        self.stats
    }

    /// Zero-copy fast path for callers holding a chunk of `len` bytes.
    ///
    /// Returns `true` when the entire `len`-byte chunk is guaranteed to pass
    /// through unmodified (e.g. inside `mdat`, `mdia`/`stbl`, `mvhd`, or
    /// non-MP4 passthrough), advancing internal state with zero allocations
    /// or copies.
    ///
    /// When this returns `false`, call [`push`](Self::push) with the chunk.
    pub fn try_advance_passthrough(&mut self, len: usize) -> bool {
        if len == 0 {
            return true;
        }
        let n = len as u64;
        match &mut self.state {
            State::Passthrough => true,
            State::SkipBytes { remaining } if *remaining >= n => {
                *remaining -= n;
                if *remaining == 0 {
                    self.enter_read_header();
                }
                true
            }
            _ => false,
        }
    }

    /// Processes `input` and appends sanitized bytes to `out`.
    pub fn push(&mut self, mut input: &[u8], out: &mut Vec<u8>) {
        while !input.is_empty() {
            match &mut self.state {
                State::Passthrough => {
                    out.extend_from_slice(input);
                    return;
                }
                State::SkipBytes { remaining } => {
                    let take = (*remaining).min(input.len() as u64) as usize;
                    out.extend_from_slice(&input[..take]);
                    input = &input[take..];
                    *remaining -= take as u64;
                    if *remaining == 0 {
                        self.enter_read_header();
                    }
                }
                State::ZeroBytes { remaining } => match remaining {
                    None => {
                        let take = input.len();
                        out.resize(out.len() + take, 0);
                        self.stats.bytes_cleared += take as u64;
                        return;
                    }
                    Some(rem) => {
                        let take = (*rem).min(input.len() as u64) as usize;
                        out.resize(out.len() + take, 0);
                        self.stats.bytes_cleared += take as u64;
                        input = &input[take..];
                        *rem -= take as u64;
                        if *rem == 0 {
                            self.enter_read_header();
                        }
                    }
                },
                State::DetectFtyp { hdr } => {
                    let need_hdr = header_target_len(hdr);
                    let take = need_hdr.saturating_sub(hdr.len()).min(input.len());
                    hdr.extend_from_slice(&input[..take]);
                    input = &input[take..];

                    if hdr.len() < 8 {
                        continue;
                    }
                    let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
                    let typ = [hdr[4], hdr[5], hdr[6], hdr[7]];
                    if &typ != b"ftyp" {
                        out.extend_from_slice(hdr);
                        self.state = State::Passthrough;
                        continue;
                    }
                    if size32 == 1 && hdr.len() < 16 {
                        continue;
                    }
                    let (header_len, total_size) = if size32 == 1 {
                        (16u64, be64(hdr, 8))
                    } else {
                        (8u64, size32)
                    };
                    // A valid `ftyp` box carries at least major_brand (4B) +
                    // minor_version (4B) = 8 bytes of payload.
                    out.extend_from_slice(hdr);
                    if total_size < header_len + 8 || total_size > MAX_FTYP_BYTES {
                        self.state = State::Passthrough;
                    } else {
                        self.state = State::CheckFtypBrand {
                            brand: Vec::with_capacity(4),
                            remaining: total_size - header_len,
                        };
                    }
                }
                State::CheckFtypBrand { brand, remaining } => {
                    let need = 4usize.saturating_sub(brand.len());
                    let take = (need as u64).min(*remaining).min(input.len() as u64) as usize;
                    out.extend_from_slice(&input[..take]);
                    brand.extend_from_slice(&input[..take]);
                    input = &input[take..];
                    *remaining -= take as u64;
                    if brand.len() == 4 {
                        if is_valid_brand(brand) {
                            self.stats.detected_mp4 = true;
                            let rem = *remaining;
                            if rem == 0 {
                                self.enter_read_header();
                            } else {
                                self.state = State::SkipBytes { remaining: rem };
                            }
                        } else {
                            self.state = State::Passthrough;
                        }
                    }
                }
                State::ReadHeader { hdr } => {
                    let frame_remaining = self.stack.last().and_then(|f| f.remaining);
                    let need_hdr = header_target_len(hdr);
                    let max_readable = frame_remaining
                        .map(|r| r.min(need_hdr as u64) as usize)
                        .unwrap_or(need_hdr);
                    let take = max_readable.saturating_sub(hdr.len()).min(input.len());
                    hdr.extend_from_slice(&input[..take]);
                    input = &input[take..];

                    if hdr.len() < 8 {
                        if frame_remaining.is_some_and(|r| hdr.len() as u64 >= r) {
                            // Container ran out of bytes before a full header.
                            let raw = std::mem::take(hdr);
                            out.extend_from_slice(&raw);
                            if let Some(top) = self.stack.last_mut() {
                                top.remaining = Some(0);
                            }
                            self.enter_read_header();
                        }
                        continue;
                    }
                    let size32 = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as u64;
                    if size32 == 1 {
                        if frame_remaining.is_some_and(|r| r < 16) {
                            // 64-bit box header cannot fit inside parent container.
                            let raw = std::mem::take(hdr);
                            self.abort_current_frame(raw, out);
                            continue;
                        }
                        if hdr.len() < 16 {
                            continue;
                        }
                    }

                    let typ = [hdr[4], hdr[5], hdr[6], hdr[7]];
                    let (header_len, total_size_opt) = match size32 {
                        0 => (8u64, None),
                        1 => {
                            let sz = be64(hdr, 8);
                            if sz < 16 {
                                let raw = std::mem::take(hdr);
                                self.abort_current_frame(raw, out);
                                continue;
                            }
                            (16u64, Some(sz))
                        }
                        s if s >= 8 => (8u64, Some(s)),
                        _ => {
                            let raw = std::mem::take(hdr);
                            self.abort_current_frame(raw, out);
                            continue;
                        }
                    };

                    // `size32 == 0` ("extends to EOF") is only valid inside an
                    // unbounded container; bounded child sizes must fit within
                    // the parent container's remaining byte budget.
                    match (frame_remaining, total_size_opt) {
                        (Some(_), None) => {
                            let raw = std::mem::take(hdr);
                            self.abort_current_frame(raw, out);
                            continue;
                        }
                        (Some(rem), Some(sz)) if sz > rem => {
                            let raw = std::mem::take(hdr);
                            self.abort_current_frame(raw, out);
                            continue;
                        }
                        _ => {}
                    }

                    let scope = self.stack.last().map(|f| f.kind).unwrap_or(ScopeKind::Root);
                    let action = classify_box(scope, typ);
                    let mut raw = std::mem::take(hdr);
                    if let Some(top) = self.stack.last_mut()
                        && let (Some(rem), Some(sz)) = (top.remaining.as_mut(), total_size_opt)
                    {
                        *rem -= sz;
                    }

                    let body_size = total_size_opt.map(|sz| sz - header_len);
                    match action {
                        BoxAction::Descend(child_kind) => {
                            out.extend_from_slice(&raw);
                            if body_size == Some(0) {
                                self.enter_read_header();
                            } else {
                                self.stack.push(Frame {
                                    kind: child_kind,
                                    remaining: body_size,
                                });
                                self.enter_read_header();
                            }
                        }
                        BoxAction::Scrub => {
                            raw[4..8].copy_from_slice(b"free");
                            out.extend_from_slice(&raw);
                            self.stats.boxes_cleared += 1;
                            match body_size {
                                Some(0) => self.enter_read_header(),
                                Some(n) => {
                                    self.state = State::ZeroBytes { remaining: Some(n) };
                                }
                                None => {
                                    self.state = State::ZeroBytes { remaining: None };
                                }
                            }
                        }
                        BoxAction::Skip => {
                            out.extend_from_slice(&raw);
                            match body_size {
                                Some(0) => self.enter_read_header(),
                                Some(n) => {
                                    self.state = State::SkipBytes { remaining: n };
                                }
                                None => {
                                    self.state = State::Passthrough;
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Flushes any trailing buffered header bytes at EOF.
    pub fn finish(&mut self, out: &mut Vec<u8>) {
        match &mut self.state {
            State::DetectFtyp { hdr } | State::ReadHeader { hdr } => {
                out.extend_from_slice(hdr);
                hdr.clear();
            }
            State::CheckFtypBrand { .. }
            | State::SkipBytes { .. }
            | State::ZeroBytes { .. }
            | State::Passthrough => {}
        }
    }

    /// Pops exhausted containers and transitions to `ReadHeader` (or skips
    /// trailing `< 8`-byte padding such as QuickTime's 4-byte `udta`
    /// terminator).
    fn enter_read_header(&mut self) {
        while self.stack.len() > 1 && self.stack.last().is_some_and(|f| f.remaining == Some(0)) {
            self.stack.pop();
        }
        if let Some(top) = self.stack.last_mut()
            && let Some(rem) = top.remaining
            && rem < 8
        {
            top.remaining = Some(0);
            if rem > 0 {
                self.state = State::SkipBytes { remaining: rem };
                return;
            }
        }
        self.state = State::ReadHeader {
            hdr: Vec::with_capacity(16),
        };
    }

    /// Emits an unparseable header verbatim and passes the rest of the current
    /// container through unmodified without corrupting enclosing containers.
    fn abort_current_frame(&mut self, raw: Vec<u8>, out: &mut Vec<u8>) {
        let emitted = raw.len() as u64;
        out.extend_from_slice(&raw);
        let rest = match self.stack.last_mut() {
            Some(top) => match top.remaining {
                Some(rem) => {
                    top.remaining = Some(0);
                    Some(rem.saturating_sub(emitted))
                }
                None => None,
            },
            None => None,
        };
        match rest {
            None => self.state = State::Passthrough,
            Some(0) => self.enter_read_header(),
            Some(n) => self.state = State::SkipBytes { remaining: n },
        }
    }
}

fn header_target_len(hdr: &[u8]) -> usize {
    if hdr.len() >= 4 && u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) == 1 {
        16
    } else {
        8
    }
}

fn be64(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 8)
        .and_then(|s| s.try_into().ok())
        .map(u64::from_be_bytes)
        .unwrap_or(0)
}

fn is_valid_brand(brand: &[u8]) -> bool {
    brand.len() == 4
        && brand.iter().all(|&b| b.is_ascii_graphic() || b == b' ')
        && brand.iter().any(|&b| b != b' ')
}

fn classify_box(scope: ScopeKind, typ: [u8; 4]) -> BoxAction {
    match scope {
        ScopeKind::Root => match &typ {
            b"moov" => BoxAction::Descend(ScopeKind::Moov),
            b"udta" => BoxAction::Descend(ScopeKind::MoovUdta),
            b"meta" => BoxAction::Scrub,
            _ => BoxAction::Skip,
        },
        ScopeKind::Moov => match &typ {
            b"trak" => BoxAction::Descend(ScopeKind::Trak),
            b"udta" => BoxAction::Descend(ScopeKind::MoovUdta),
            b"meta" => BoxAction::Scrub,
            _ => BoxAction::Skip,
        },
        ScopeKind::Trak => match &typ {
            b"udta" => BoxAction::Descend(ScopeKind::TrakUdta),
            b"meta" => BoxAction::Scrub,
            _ => BoxAction::Skip,
        },
        ScopeKind::MoovUdta => {
            if should_scrub_in_udta(typ, true) {
                BoxAction::Scrub
            } else {
                BoxAction::Skip
            }
        }
        ScopeKind::TrakUdta => {
            if should_scrub_in_udta(typ, false) {
                BoxAction::Scrub
            } else {
                BoxAction::Skip
            }
        }
    }
}

fn should_scrub_in_udta(typ: [u8; 4], is_moov_level: bool) -> bool {
    // QuickTime / iTunes international atoms begin with 0xA9 ('©'):
    // ©nam, ©too, ©cmt, ©day, ©ART, ©alb, ©cpy, ©des, ©enc, ©gen, ©inf, ©wrt…
    if typ[0] == 0xA9 {
        return true;
    }
    match &typ {
        b"meta" | b"XMP_" | b"titl" | b"dscp" | b"cprt" | b"auth" | b"perf" | b"gnre" | b"yrrc"
        | b"albm" | b"kywd" | b"loci" | b"tags" | b"desc" | b"ldes" => true,
        // `name` at movie level is an identifying movie name; inside `trak/udta`
        // QuickTime uses `name` for human-readable track labels (audio/subtitles).
        b"name" => is_moov_level,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp4_box(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(8 + payload.len());
        out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(payload);
        out
    }

    fn mp4_box_large(typ: &[u8; 4], payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::with_capacity(16 + payload.len());
        out.extend_from_slice(&1u32.to_be_bytes());
        out.extend_from_slice(typ);
        out.extend_from_slice(&((16 + payload.len()) as u64).to_be_bytes());
        out.extend_from_slice(payload);
        out
    }

    fn itunes_tag(atom: &[u8; 4], text: &str) -> Vec<u8> {
        let mut data = vec![0, 0, 0, 1, 0, 0, 0, 0];
        data.extend_from_slice(text.as_bytes());
        mp4_box(atom, &mp4_box(b"data", &data))
    }

    struct SampleMp4 {
        mp4: Vec<u8>,
        chpl: Vec<u8>,
        mdia: Vec<u8>,
        track_name: Vec<u8>,
        mdat: Vec<u8>,
    }

    fn sample_faststart_mp4() -> SampleMp4 {
        let ftyp = mp4_box(b"ftyp", b"isom\0\0\x02\0isomiso2mp41");

        // mvhd (version 0, timescale=1000, duration=7_200_000)
        let mut mvhd_body = vec![0u8; 100];
        mvhd_body[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd_body[16..20].copy_from_slice(&7_200_000u32.to_be_bytes());
        let mvhd = mp4_box(b"mvhd", &mvhd_body);

        // moov/udta/meta with iTunes title + encoder + comment
        let mut ilst_body = Vec::new();
        ilst_body.extend_from_slice(&itunes_tag(b"\xA9nam", "Pelicula.Secreta.2026.2160p-GRP"));
        ilst_body.extend_from_slice(&itunes_tag(b"\xA9too", "Lavf61.7.100"));
        ilst_body.extend_from_slice(&itunes_tag(b"\xA9cmt", "https://private-tracker.example"));
        let mut meta_body = vec![0u8; 4]; // FullBox version + flags
        meta_body.extend_from_slice(&mp4_box(b"ilst", &ilst_body));
        let moov_udta_meta = mp4_box(b"meta", &meta_body);

        // Nero chapters inside udta (must be preserved!)
        let chpl = mp4_box(b"chpl", b"\x01\x00\x00\x00\x00\x00\x00\x00\x01Chapter 1");
        let qt_cmt = mp4_box(b"\xA9inf", b"Secret release info");
        let mut moov_udta_body = Vec::new();
        moov_udta_body.extend_from_slice(&moov_udta_meta);
        moov_udta_body.extend_from_slice(&chpl);
        moov_udta_body.extend_from_slice(&qt_cmt);
        // QuickTime trailing 4-byte 0x00000000 terminator inside udta
        moov_udta_body.extend_from_slice(&[0, 0, 0, 0]);
        let moov_udta = mp4_box(b"udta", &moov_udta_body);

        // trak with mdia (must be preserved), trak/meta (scrubbed), and
        // trak/udta containing both `name` (preserved) and `©too` (scrubbed).
        let mdia = mp4_box(b"mdia", b"CODEC_STBL_STCO_OFFSET_TABLE_DATA_INTACT");
        let track_name = mp4_box(b"name", b"Castellano 5.1");
        let track_enc = mp4_box(b"\xA9too", b"HandBrake 1.9.0");
        let mut trak_udta_body = Vec::new();
        trak_udta_body.extend_from_slice(&track_name);
        trak_udta_body.extend_from_slice(&track_enc);
        let trak_meta = mp4_box(b"meta", b"\0\0\0\0TRACK_SECRET_TAG");
        let mut trak_body = Vec::new();
        trak_body.extend_from_slice(&mdia);
        trak_body.extend_from_slice(&trak_meta);
        trak_body.extend_from_slice(&mp4_box(b"udta", &trak_udta_body));
        let trak = mp4_box(b"trak", &trak_body);

        let mut moov_body = Vec::new();
        moov_body.extend_from_slice(&mvhd);
        moov_body.extend_from_slice(&moov_udta);
        moov_body.extend_from_slice(&trak);
        let moov = mp4_box(b"moov", &moov_body);

        let mdat_payload = vec![0xABu8; 4096];
        let mdat = mp4_box(b"mdat", &mdat_payload);

        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&ftyp);
        mp4.extend_from_slice(&moov);
        mp4.extend_from_slice(&mdat);
        SampleMp4 {
            mp4,
            chpl,
            mdia,
            track_name,
            mdat,
        }
    }

    fn run_chunked(
        data: &[u8],
        chunk_size: usize,
        use_fast_path: bool,
    ) -> (Vec<u8>, Mp4SanitizeStats) {
        let mut s = Mp4Sanitizer::new();
        let mut out = Vec::with_capacity(data.len());
        for chunk in data.chunks(chunk_size) {
            if use_fast_path && s.try_advance_passthrough(chunk.len()) {
                out.extend_from_slice(chunk);
            } else {
                s.push(chunk, &mut out);
            }
        }
        s.finish(&mut out);
        (out, s.stats())
    }

    #[test]
    fn sanitizes_faststart_mp4_in_place_and_preserves_structure() {
        let SampleMp4 {
            mp4,
            chpl,
            mdia,
            track_name,
            mdat,
        } = sample_faststart_mp4();
        let (out, stats) = run_chunked(&mp4, 65536, false);

        assert_eq!(out.len(), mp4.len(), "exact byte length preserved");
        assert!(stats.detected_mp4);
        assert_eq!(stats.boxes_cleared, 4); // moov/udta/meta, moov/udta/©inf, trak/meta, trak/udta/©too
        assert!(stats.bytes_cleared > 0);

        let text = String::from_utf8_lossy(&out);
        assert!(!text.contains("Pelicula.Secreta"));
        assert!(!text.contains("Lavf61"));
        assert!(!text.contains("private-tracker"));
        assert!(!text.contains("Secret release info"));
        assert!(!text.contains("TRACK_SECRET_TAG"));
        assert!(!text.contains("HandBrake"));

        // Preserved structural boxes & payload must be bit-for-bit intact.
        assert!(out.windows(chpl.len()).any(|w| w == chpl.as_slice()));
        assert!(out.windows(mdia.len()).any(|w| w == mdia.as_slice()));
        assert!(
            out.windows(track_name.len())
                .any(|w| w == track_name.as_slice())
        );
        assert!(out.windows(mdat.len()).any(|w| w == mdat.as_slice()));

        // Chunk-size invariance and fast-path equivalence.
        for chunk_sz in [1, 3, 7, 13, 64, 512, 4096] {
            let (chunked, cs) = run_chunked(&mp4, chunk_sz, false);
            assert_eq!(chunked, out, "mismatch at chunk_size={chunk_sz}");
            assert_eq!(cs, stats);

            let (fast, fs) = run_chunked(&mp4, chunk_sz, true);
            assert_eq!(fast, out, "fast-path mismatch at chunk_size={chunk_sz}");
            assert_eq!(fs, stats);
        }
    }

    #[test]
    fn sanitizes_trailing_moov_after_64bit_largesize_mdat() {
        let ftyp = mp4_box(b"ftyp", b"mp42\0\0\0\0isommp42");
        let mdat_payload = vec![0x5Au8; 64 * 1024];
        let mdat = mp4_box_large(b"mdat", &mdat_payload);

        let mut meta_body = vec![0u8; 4];
        meta_body.extend_from_slice(&mp4_box(
            b"ilst",
            &itunes_tag(b"\xA9nam", "Trailing.Moov.Title.2026"),
        ));
        let moov = mp4_box(b"moov", &mp4_box(b"meta", &meta_body));

        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&ftyp);
        mp4.extend_from_slice(&mdat);
        mp4.extend_from_slice(&moov);

        let (out, stats) = run_chunked(&mp4, 4096, true);
        assert_eq!(out.len(), mp4.len());
        assert!(stats.detected_mp4);
        assert_eq!(stats.boxes_cleared, 1);
        assert!(!String::from_utf8_lossy(&out).contains("Trailing.Moov.Title"));
        assert!(out.windows(mdat.len()).any(|w| w == mdat.as_slice()));

        let (by_byte, _) = run_chunked(&mp4, 1, false);
        assert_eq!(by_byte, out);
    }

    #[test]
    fn handles_unbounded_trailing_moov_and_top_level_meta() {
        let ftyp = mp4_box(b"ftyp", b"isom\0\0\0\0isom");
        let inner = mp4_box(b"meta", b"\0\0\0\0UNBOUNDED_MOOV_SECRET");
        let mut moov = Vec::new();
        moov.extend_from_slice(&0u32.to_be_bytes()); // size 0 -> extends to EOF
        moov.extend_from_slice(b"moov");
        moov.extend_from_slice(&inner);

        let mut mp4 = Vec::new();
        mp4.extend_from_slice(&ftyp);
        mp4.extend_from_slice(&moov);

        let (out, stats) = run_chunked(&mp4, 5, true);
        assert_eq!(out.len(), mp4.len());
        assert!(stats.detected_mp4);
        assert_eq!(stats.boxes_cleared, 1);
        assert!(!String::from_utf8_lossy(&out).contains("UNBOUNDED_MOOV_SECRET"));

        // Top-level size-0 meta extending to EOF.
        let mut top_meta = Vec::new();
        top_meta.extend_from_slice(&ftyp);
        top_meta.extend_from_slice(&0u32.to_be_bytes());
        top_meta.extend_from_slice(b"meta");
        top_meta.extend_from_slice(b"TOP_LEVEL_EOF_SECRET");
        let (out2, stats2) = run_chunked(&top_meta, 7, false);
        assert_eq!(out2.len(), top_meta.len());
        assert!(stats2.detected_mp4);
        assert_eq!(stats2.boxes_cleared, 1);
        assert_eq!(stats2.bytes_cleared, 20);
        assert!(!String::from_utf8_lossy(&out2).contains("TOP_LEVEL_EOF_SECRET"));
    }

    #[test]
    fn non_mp4_truncated_and_malformed_inputs_keep_exact_length() {
        // Non-MP4 binary
        let random = b"PK\x03\x04not an mp4 file at all 1234567890";
        let (out, stats) = run_chunked(random, 3, true);
        assert_eq!(out, random);
        assert!(!stats.detected_mp4);

        // Fake ftyp with non-ASCII brand
        let fake_ftyp = mp4_box(b"ftyp", &[0, 0, 0, 0, 0, 0, 0, 0]);
        let (out, stats) = run_chunked(&fake_ftyp, 2, true);
        assert_eq!(out, fake_ftyp);
        assert!(!stats.detected_mp4);

        // Truncated files of every prefix length preserve exact byte length
        let mp4 = sample_faststart_mp4().mp4;
        for cut in [0, 1, 4, 7, 8, 11, 15, 24, 30, 50, 140] {
            let prefix = &mp4[..cut.min(mp4.len())];
            let (out, _) = run_chunked(prefix, 3, false);
            assert_eq!(out.len(), prefix.len(), "length mismatch at cut={cut}");
        }

        // Malformed child inside udta aborts only udta, still sanitizing sibling trak/meta
        let ftyp = mp4_box(b"ftyp", b"isom\0\0\0\0isom");
        let mut bad_udta_payload = Vec::new();
        bad_udta_payload.extend_from_slice(&9999u32.to_be_bytes()); // overflows udta
        bad_udta_payload.extend_from_slice(b"meta");
        bad_udta_payload.extend_from_slice(b"bad!");
        let bad_udta = mp4_box(b"udta", &bad_udta_payload);
        let good_trak = mp4_box(b"trak", &mp4_box(b"meta", b"\0\0\0\0SIBLING_SECRET"));
        let mut moov_body = Vec::new();
        moov_body.extend_from_slice(&bad_udta);
        moov_body.extend_from_slice(&good_trak);
        let mut malformed = Vec::new();
        malformed.extend_from_slice(&ftyp);
        malformed.extend_from_slice(&mp4_box(b"moov", &moov_body));

        let (out, stats) = run_chunked(&malformed, 5, true);
        assert_eq!(out.len(), malformed.len());
        assert!(stats.detected_mp4);
        assert_eq!(stats.boxes_cleared, 1);
        assert!(!String::from_utf8_lossy(&out).contains("SIBLING_SECRET"));
        assert!(
            out.windows(bad_udta.len())
                .any(|w| w == bad_udta.as_slice())
        );
    }
}
