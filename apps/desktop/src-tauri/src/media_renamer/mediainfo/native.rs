//! Built-in reader for Matroska/WebM and MP4/MOV track headers, used only
//! when neither a `-mediainfo.xml` nor libmediainfo is available.
//!
//! It fills the MediaInfo parameter names the renamer reads (`Format`,
//! `CodecID`, `Width`, `Height`, `Channel(s)`, `Language`, `Forced`,
//! `HDR_Format*`) from the container headers only; it does not decode
//! bitstreams, so DTS-HD/DTS:X, Atmos in Matroska E-AC-3/TrueHD and HDR
//! signalled only in the video stream are not seen. Results from here are
//! marked approximate.

use super::{Kind, Snapshot, Track};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

/// Upper bound for a header we load into memory (Tracks / moov).
const MAX_HEADER: u64 = 64 * 1024 * 1024;

pub fn snapshot(path: &Path) -> Option<Snapshot> {
    let mut f = File::open(path).ok()?;
    let mut magic = [0u8; 12];
    f.read_exact(&mut magic).ok()?;
    f.seek(SeekFrom::Start(0)).ok()?;
    if magic[..4] == [0x1A, 0x45, 0xDF, 0xA3] {
        return matroska(&mut f);
    }
    if matches!(
        &magic[4..8],
        b"ftyp" | b"moov" | b"mdat" | b"free" | b"wide" | b"skip"
    ) {
        return mp4(&mut f);
    }
    None
}

fn kv(track: &mut Track, k: &str, v: impl Into<String>) {
    let v = v.into();
    if !v.is_empty() {
        track.push((k.to_string(), v));
    }
}

/// MediaInfo reports ISO 639-1 where it can; tmm accepts any form.
fn language(tag: &str) -> String {
    let t = tag.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("und") {
        return String::new();
    }
    if t.eq_ignore_ascii_case("pt-br") {
        return t.to_string();
    }
    t.split(['-', '_']).next().unwrap_or(t).to_string()
}

// ------------------------------------------------------------- Matroska --

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const SEEK_HEAD: u32 = 0x114D_9B74;
const SEEK: u32 = 0x4DBB;
const SEEK_ID: u32 = 0x53AB;
const SEEK_POSITION: u32 = 0x53AC;
const TRACKS: u32 = 0x1654_AE6B;
const CLUSTER: u32 = 0x1F43_B675;
const TRACK_ENTRY: u32 = 0xAE;
const TRACK_TYPE: u32 = 0x83;
const CODEC_ID: u32 = 0x86;
const CODEC_PRIVATE: u32 = 0x63A2;
const LANGUAGE: u32 = 0x22_B59C;
const LANGUAGE_BCP47: u32 = 0x22_B59D;
const FLAG_DEFAULT: u32 = 0x88;
const FLAG_FORCED: u32 = 0x55AA;
const VIDEO: u32 = 0xE0;
const PIXEL_WIDTH: u32 = 0xB0;
const PIXEL_HEIGHT: u32 = 0xBA;
const STEREO_MODE: u32 = 0x53B8;
const COLOUR: u32 = 0x55B0;
const TRANSFER: u32 = 0x55BA;
const MASTERING: u32 = 0x55D0;
const AUDIO: u32 = 0xE1;
const CHANNELS: u32 = 0x9F;
const BLOCK_ADDITION_MAPPING: u32 = 0x41E4;
const BLOCK_ADD_ID_TYPE: u32 = 0x41E7;

/// Reads an element ID (marker bits kept). Returns (id, length).
fn ebml_id(b: &[u8]) -> Option<(u32, usize)> {
    let first = *b.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 4 || b.len() < len {
        return None;
    }
    Some((
        b[..len].iter().fold(0u32, |a, x| (a << 8) | u32::from(*x)),
        len,
    ))
}

/// Reads an element size. `None` size = unknown.
fn ebml_size(b: &[u8]) -> Option<(Option<u64>, usize)> {
    let first = *b.first()?;
    let len = first.leading_zeros() as usize + 1;
    if len > 8 || b.len() < len {
        return None;
    }
    let mask = if len == 8 { 0 } else { 0xFFu8 >> len };
    let mut v = u64::from(first & mask);
    let mut all_ones = (first & mask) == mask;
    for x in &b[1..len] {
        v = (v << 8) | u64::from(*x);
        all_ones &= *x == 0xFF;
    }
    Some((if all_ones { None } else { Some(v) }, len))
}

/// Children of an in-memory master element.
fn ebml_children(mut b: &[u8]) -> Vec<(u32, &[u8])> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let Some((id, il)) = ebml_id(b) else { break };
        let Some((size, sl)) = ebml_size(&b[il..]) else {
            break;
        };
        let start = il + sl;
        let end = match size {
            Some(s) => start
                .saturating_add(usize::try_from(s).unwrap_or(usize::MAX))
                .min(b.len()),
            None => b.len(),
        };
        out.push((id, &b[start..end]));
        b = &b[end..];
    }
    out
}

fn uint(b: &[u8]) -> u64 {
    b.iter().take(8).fold(0u64, |a, x| (a << 8) | u64::from(*x))
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b)
        .trim_end_matches('\0')
        .to_string()
}

fn read_header<R: Read + Seek>(f: &mut R) -> Option<(u32, Option<u64>, u64)> {
    let mut buf = [0u8; 12];
    let pos = f.stream_position().ok()?;
    let n = f.read(&mut buf).ok()?;
    let (id, il) = ebml_id(&buf[..n])?;
    let (size, sl) = ebml_size(&buf[il..n])?;
    let body = pos + (il + sl) as u64;
    f.seek(SeekFrom::Start(body)).ok()?;
    Some((id, size, body))
}

fn read_body<R: Read>(f: &mut R, size: u64) -> Option<Vec<u8>> {
    if size > MAX_HEADER {
        return None;
    }
    let mut v = vec![0u8; usize::try_from(size).ok()?];
    f.read_exact(&mut v).ok()?;
    Some(v)
}

fn matroska<R: Read + Seek>(f: &mut R) -> Option<Snapshot> {
    let (id, size, body) = read_header(f)?;
    if id != EBML {
        return None;
    }
    f.seek(SeekFrom::Start(body + size?)).ok()?;
    let (id, seg_size, seg_start) = read_header(f)?;
    if id != SEGMENT {
        return None;
    }
    let seg_end = seg_size.map(|s| seg_start + s);
    let mut tracks_pos: Option<u64> = None;
    let mut pos = seg_start;
    for _ in 0..10_000 {
        if seg_end.is_some_and(|e| pos >= e) {
            break;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        let Some((id, size, body)) = read_header(f) else {
            break;
        };
        match id {
            TRACKS => return tracks_snapshot(&read_body(f, size?)?),
            SEEK_HEAD => {
                let data = read_body(f, size?)?;
                for (cid, seek) in ebml_children(&data) {
                    if cid != SEEK {
                        continue;
                    }
                    let fields = ebml_children(seek);
                    let target = fields
                        .iter()
                        .find(|(i, _)| *i == SEEK_ID)
                        .map(|(_, v)| uint(v));
                    let at = fields
                        .iter()
                        .find(|(i, _)| *i == SEEK_POSITION)
                        .map(|(_, v)| uint(v));
                    if target == Some(u64::from(TRACKS))
                        && let Some(at) = at
                    {
                        tracks_pos = Some(seg_start + at);
                    }
                }
            }
            CLUSTER => break,
            _ => {}
        }
        match size {
            Some(s) => pos = body + s,
            None => break,
        }
    }
    let at = tracks_pos?;
    f.seek(SeekFrom::Start(at)).ok()?;
    let (id, size, _) = read_header(f)?;
    if id != TRACKS {
        return None;
    }
    tracks_snapshot(&read_body(f, size?)?)
}

fn mkv_video_format(codec: &str, private: &[u8], t: &mut Track) {
    let (format, version) = match codec {
        "V_MPEG4/ISO/AVC" => ("AVC", ""),
        "V_MPEGH/ISO/HEVC" => ("HEVC", ""),
        "V_AV1" => ("AV1", ""),
        "V_VP9" => ("VP9", ""),
        "V_VP8" => ("VP8", ""),
        "V_MPEG4/ISO/ASP" | "V_MPEG4/ISO/SP" | "V_MPEG4/ISO/AP" => ("MPEG-4 Visual", ""),
        "V_MPEG1" => ("MPEG Video", "Version 1"),
        "V_MPEG2" => ("MPEG Video", "Version 2"),
        "V_THEORA" => ("Theora", ""),
        "V_PRORES" => ("ProRes", ""),
        "V_MS/VFW/FOURCC" if private.len() >= 20 => {
            let fourcc = text(&private[16..20]);
            kv(t, "CodecID", fourcc.clone());
            let f = match fourcc.to_uppercase().as_str() {
                "XVID" | "DIVX" | "DX50" | "FMP4" | "MP4V" => "MPEG-4 Visual",
                "WVC1" => "VC-1",
                "H264" | "AVC1" | "X264" => "AVC",
                _ => "",
            };
            kv(t, "Format", f);
            return;
        }
        _ => ("", ""),
    };
    kv(t, "CodecID", codec);
    kv(t, "Format", format);
    kv(t, "Format_Version", version);
}

fn mkv_audio_format(codec: &str, t: &mut Track) {
    let (format, profile, commercial) = match codec {
        "A_AC3" | "A_AC3/BSID9" | "A_AC3/BSID10" => ("AC-3", "", ""),
        "A_EAC3" => ("E-AC-3", "", ""),
        "A_DTS" | "A_DTS/EXPRESS" => ("DTS", "", ""),
        "A_DTS/LOSSLESS" => ("DTS", "MA / Core", ""),
        "A_TRUEHD" => ("MLP FBA", "", "Dolby TrueHD"),
        "A_MLP" => ("MLP", "", ""),
        "A_OPUS" => ("Opus", "", ""),
        "A_VORBIS" => ("Vorbis", "", ""),
        "A_FLAC" => ("FLAC", "", ""),
        "A_ALAC" => ("ALAC", "", ""),
        "A_MPEG/L3" => ("MPEG Audio", "Layer 3", ""),
        "A_MPEG/L2" => ("MPEG Audio", "Layer 2", ""),
        c if c.starts_with("A_AAC") => ("AAC", "", ""),
        c if c.starts_with("A_PCM") => ("PCM", "", ""),
        _ => ("", "", ""),
    };
    kv(t, "Format", format);
    kv(t, "Format_Profile", profile);
    kv(t, "Format_Commercial_IfAny", commercial);
    kv(t, "CodecID", codec);
}

fn tracks_snapshot(data: &[u8]) -> Option<Snapshot> {
    let mut snap = Snapshot::default();
    let (mut audio, mut text_count) = (0, 0);
    let mut general: Track = vec![("Format".into(), "Matroska".into())];
    for (id, entry) in ebml_children(data) {
        if id != TRACK_ENTRY {
            continue;
        }
        let fields = ebml_children(entry);
        let get = |want: u32| fields.iter().find(|(i, _)| *i == want).map(|(_, v)| *v);
        let ttype = get(TRACK_TYPE).map(uint).unwrap_or(0);
        let codec = get(CODEC_ID).map(text).unwrap_or_default();
        let lang = match (get(LANGUAGE_BCP47), get(LANGUAGE)) {
            (Some(b), _) => language(&text(b)),
            (None, Some(l)) => language(&text(l)),
            (None, None) => "en".to_string(), // Matroska default: "eng"
        };
        let mut t: Track = Vec::new();
        match ttype {
            1 => {
                mkv_video_format(&codec, get(CODEC_PRIVATE).unwrap_or(&[]), &mut t);
                if let Some(v) = get(VIDEO) {
                    let vf = ebml_children(v);
                    let vget = |want: u32| vf.iter().find(|(i, _)| *i == want).map(|(_, v)| *v);
                    kv(
                        &mut t,
                        "Width",
                        vget(PIXEL_WIDTH)
                            .map(|b| uint(b).to_string())
                            .unwrap_or_default(),
                    );
                    kv(
                        &mut t,
                        "Height",
                        vget(PIXEL_HEIGHT)
                            .map(|b| uint(b).to_string())
                            .unwrap_or_default(),
                    );
                    match vget(STEREO_MODE).map(uint) {
                        Some(1 | 11) => {
                            kv(&mut t, "MultiView_Count", "2");
                            kv(&mut t, "MultiView_Layout", "Side by Side");
                        }
                        Some(2 | 3) => {
                            kv(&mut t, "MultiView_Count", "2");
                            kv(&mut t, "MultiView_Layout", "Top-Bottom");
                        }
                        _ => {}
                    }
                    let (mut pq, mut mastering) = (false, false);
                    if let Some(colour) = vget(COLOUR) {
                        for (cid, cv) in ebml_children(colour) {
                            if cid == TRANSFER && uint(cv) == 16 {
                                pq = true;
                            }
                            if cid == MASTERING {
                                mastering = true;
                            }
                        }
                    }
                    let dolby_vision = fields
                        .iter()
                        .filter(|(i, _)| *i == BLOCK_ADDITION_MAPPING)
                        .any(|(_, m)| {
                            ebml_children(m).iter().any(|(i, v)| {
                                *i == BLOCK_ADD_ID_TYPE
                                    && matches!(uint(v), 0x6476_6343 | 0x6476_7643)
                            })
                        });
                    match (dolby_vision, pq) {
                        (true, true) => {
                            kv(&mut t, "HDR_Format", "Dolby Vision");
                            kv(&mut t, "HDR_Format_Compatibility", "HDR10");
                        }
                        (true, false) => kv(&mut t, "HDR_Format", "Dolby Vision"),
                        (false, true) => {
                            if mastering {
                                kv(&mut t, "HDR_Format", "SMPTE ST 2086");
                            }
                            kv(&mut t, "HDR_Format_Compatibility", "HDR10");
                        }
                        _ => {}
                    }
                }
                snap.push(Kind::Video, t);
            }
            2 => {
                audio += 1;
                mkv_audio_format(&codec, &mut t);
                if let Some(a) = get(AUDIO)
                    && let Some((_, ch)) =
                        ebml_children(a).into_iter().find(|(i, _)| *i == CHANNELS)
                {
                    kv(&mut t, "Channel(s)", uint(ch).to_string());
                }
                kv(&mut t, "Language", lang);
                kv(
                    &mut t,
                    "Default",
                    if get(FLAG_DEFAULT).map(uint).unwrap_or(1) == 1 {
                        "Yes"
                    } else {
                        "No"
                    },
                );
                snap.push(Kind::Audio, t);
            }
            17 => {
                text_count += 1;
                kv(&mut t, "CodecID", codec);
                kv(&mut t, "Language", lang);
                kv(
                    &mut t,
                    "Forced",
                    if get(FLAG_FORCED).map(uint).unwrap_or(0) == 1 {
                        "Yes"
                    } else {
                        "No"
                    },
                );
                snap.push(Kind::Text, t);
            }
            _ => {}
        }
    }
    general.push(("AudioCount".into(), audio.to_string()));
    general.push(("TextCount".into(), text_count.to_string()));
    snap.push(Kind::General, general);
    Some(snap)
}

// ------------------------------------------------------------------ MP4 --

/// Children boxes of an in-memory box body.
fn mp4_boxes(mut b: &[u8]) -> Vec<([u8; 4], &[u8])> {
    let mut out = Vec::new();
    while b.len() >= 8 {
        let size32 = u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as u64;
        let typ = [b[4], b[5], b[6], b[7]];
        let (header, size) = match size32 {
            0 => (8usize, b.len() as u64),
            1 if b.len() >= 16 => (
                16usize,
                u64::from_be_bytes(b[8..16].try_into().unwrap_or([0; 8])),
            ),
            1 => break,
            s => (8usize, s),
        };
        let size = usize::try_from(size).unwrap_or(usize::MAX).min(b.len());
        if size < header {
            break;
        }
        out.push((typ, &b[header..size]));
        b = &b[size..];
    }
    out
}

fn find<'a>(b: &'a [u8], path: &[&[u8; 4]]) -> Option<&'a [u8]> {
    let (first, rest) = path.split_first()?;
    let (_, body) = mp4_boxes(b).into_iter().find(|(t, _)| t == *first)?;
    if rest.is_empty() {
        Some(body)
    } else {
        find(body, rest)
    }
}

fn be16(b: &[u8], at: usize) -> u64 {
    b.get(at..at + 2)
        .map(|s| u64::from(u16::from_be_bytes([s[0], s[1]])))
        .unwrap_or(0)
}

fn mp4<R: Read + Seek>(f: &mut R) -> Option<Snapshot> {
    let len = f.seek(SeekFrom::End(0)).ok()?;
    let mut pos = 0u64;
    for _ in 0..1000 {
        if pos + 8 > len {
            break;
        }
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        let mut size = u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]]));
        let mut header = 8;
        if size == 1 {
            f.read_exact(&mut h[8..16]).ok()?;
            size = u64::from_be_bytes(h[8..16].try_into().ok()?);
            header = 16;
        } else if size == 0 {
            size = len - pos;
        }
        if size < header {
            break;
        }
        if &h[4..8] == b"moov" {
            let body = read_body(f, size - header)?;
            return moov_snapshot(&body);
        }
        pos += size;
    }
    None
}

fn moov_snapshot(moov: &[u8]) -> Option<Snapshot> {
    let mut snap = Snapshot::default();
    let (mut audio, mut text_count) = (0, 0);
    let mut general: Track = vec![("Format".into(), "MPEG-4".into())];
    for (typ, trak) in mp4_boxes(moov) {
        if &typ != b"trak" {
            continue;
        }
        let Some(mdia) = find(trak, &[b"mdia"]) else {
            continue;
        };
        let handler = find(mdia, &[b"hdlr"])
            .and_then(|h| h.get(8..12))
            .map(|s| [s[0], s[1], s[2], s[3]])
            .unwrap_or_default();
        let lang = find(mdia, &[b"mdhd"])
            .and_then(|m| {
                let at = if m.first() == Some(&1) { 32 } else { 20 };
                let packed = be16(m, at) as u16;
                let chars: String = [(packed >> 10) & 31, (packed >> 5) & 31, packed & 31]
                    .iter()
                    .map(|c| char::from(u8::try_from(c + 0x60).unwrap_or(b'?')))
                    .collect();
                chars
                    .chars()
                    .all(|c| c.is_ascii_lowercase())
                    .then_some(chars)
            })
            .map(|l| language(&l))
            .unwrap_or_default();
        let stsd = find(mdia, &[b"minf", b"stbl", b"stsd"]);
        // stsd: version/flags (4), entry count (4), then sample entries
        let entry = stsd
            .and_then(|s| s.get(8..))
            .and_then(|s| mp4_boxes(s).into_iter().next());
        let mut t: Track = Vec::new();
        match &handler {
            b"vide" => {
                if let Some((fourcc, body)) = entry {
                    let code = String::from_utf8_lossy(&fourcc).to_string();
                    kv(&mut t, "CodecID", code.clone());
                    let format = match &fourcc {
                        b"avc1" | b"avc3" => "AVC",
                        b"hvc1" | b"hev1" | b"dvh1" | b"dvhe" => "HEVC",
                        b"av01" => "AV1",
                        b"vp09" => "VP9",
                        b"mp4v" => "MPEG-4 Visual",
                        b"apcn" | b"apch" | b"apcs" | b"apco" | b"ap4h" => "ProRes",
                        _ => "",
                    };
                    kv(&mut t, "Format", format);
                    // VisualSampleEntry: 8 bytes SampleEntry, 16 pre-defined, then width/height
                    kv(&mut t, "Width", be16(body, 24).to_string());
                    kv(&mut t, "Height", be16(body, 26).to_string());
                    let children = body.get(78..).map(mp4_boxes).unwrap_or_default();
                    let dv = matches!(&fourcc, b"dvh1" | b"dvhe")
                        || children.iter().any(|(c, _)| c == b"dvcC" || c == b"dvvC");
                    let pq = children.iter().any(|(c, b)| {
                        c == b"colr" && b.get(..4) == Some(b"nclx") && be16(b, 6) == 16
                    });
                    let mastering = children.iter().any(|(c, _)| c == b"mdcv");
                    match (dv, pq) {
                        (true, true) => {
                            kv(&mut t, "HDR_Format", "Dolby Vision");
                            kv(&mut t, "HDR_Format_Compatibility", "HDR10");
                        }
                        (true, false) => kv(&mut t, "HDR_Format", "Dolby Vision"),
                        (false, true) => {
                            if mastering {
                                kv(&mut t, "HDR_Format", "SMPTE ST 2086");
                            }
                            kv(&mut t, "HDR_Format_Compatibility", "HDR10");
                        }
                        _ => {}
                    }
                }
                snap.push(Kind::Video, t);
            }
            b"soun" => {
                audio += 1;
                if let Some((fourcc, body)) = entry {
                    kv(
                        &mut t,
                        "CodecID",
                        String::from_utf8_lossy(&fourcc).to_string(),
                    );
                    // AudioSampleEntry: 8 SampleEntry, 8 reserved, channelcount at 16
                    let mut channels = be16(body, 16);
                    let children = body.get(28..).map(mp4_boxes).unwrap_or_default();
                    let (format, profile) = match &fourcc {
                        b"mp4a" => ("AAC", ""),
                        b"ac-3" => ("AC-3", ""),
                        b"ec-3" => ("E-AC-3", ""),
                        b"dtsc" | b"dtse" => ("DTS", ""),
                        b"dtsh" => ("DTS", "HRA / Core"),
                        b"dtsl" => ("DTS", "MA / Core"),
                        b"mlpa" => ("MLP FBA", ""),
                        b"Opus" => ("Opus", ""),
                        b"fLaC" => ("FLAC", ""),
                        b"alac" => ("ALAC", ""),
                        b".mp3" => ("MPEG Audio", "Layer 3"),
                        b"lpcm" | b"sowt" | b"twos" | b"ipcm" => ("PCM", ""),
                        _ => ("", ""),
                    };
                    kv(&mut t, "Format", format);
                    kv(&mut t, "Format_Profile", profile);
                    if &fourcc == b"mlpa" {
                        kv(&mut t, "Format_Commercial_IfAny", "Dolby TrueHD");
                    }
                    const ACMOD: [u64; 8] = [2, 1, 2, 3, 3, 4, 4, 5];
                    if let Some((_, dac3)) = children.iter().find(|(c, _)| c == b"dac3")
                        && dac3.len() >= 3
                    {
                        let bits = u32::from_be_bytes([0, dac3[0], dac3[1], dac3[2]]);
                        channels = ACMOD[((bits >> 11) & 7) as usize] + u64::from((bits >> 10) & 1);
                    }
                    if let Some((_, dec3)) = children.iter().find(|(c, _)| c == b"dec3")
                        && dec3.len() >= 5
                    {
                        // data_rate(13) num_ind_sub(3) | fscod(2) bsid(5) res(1) asvc(1) bsmod(3) acmod(3) lfeon(1) res(3) num_dep_sub(4) ...
                        let num_ind_sub = usize::from(dec3[1] & 7) + 1;
                        let bits = u32::from_be_bytes([dec3[2], dec3[3], dec3[4], 0]);
                        channels = ACMOD[((bits >> 17) & 7) as usize] + u64::from((bits >> 16) & 1);
                        // each independent substream takes 3 bytes (+1 with
                        // dependent substreams); after them, the optional
                        // `flag_ec3_extension_type_a` marks Atmos (JOC)
                        let mut at = 2;
                        for _ in 0..num_ind_sub {
                            let num_dep = dec3.get(at + 2).map(|b| (b >> 1) & 15).unwrap_or(0);
                            at += if num_dep > 0 { 4 } else { 3 };
                        }
                        if dec3.get(at).is_some_and(|b| b & 1 == 1) {
                            kv(
                                &mut t,
                                "Format_Commercial_IfAny",
                                "Dolby Digital Plus with Dolby Atmos",
                            );
                        }
                    }
                    kv(&mut t, "Channel(s)", channels.to_string());
                }
                kv(&mut t, "Language", lang);
                snap.push(Kind::Audio, t);
            }
            b"sbtl" | b"subt" | b"text" | b"clcp" => {
                text_count += 1;
                kv(&mut t, "Language", lang);
                snap.push(Kind::Text, t);
            }
            _ => {}
        }
    }
    general.push(("AudioCount".into(), audio.to_string()));
    general.push(("TextCount".into(), text_count.to_string()));
    snap.push(Kind::General, general);
    Some(snap)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn el(id: u32, body: &[u8]) -> Vec<u8> {
        let mut v = Vec::new();
        let idb = id.to_be_bytes();
        let skip = idb.iter().position(|b| *b != 0).unwrap_or(3);
        v.extend_from_slice(&idb[skip..]);
        // 8-byte size
        v.push(0x01);
        v.extend_from_slice(&(body.len() as u64).to_be_bytes()[1..]);
        v.extend_from_slice(body);
        v
    }

    fn uel(id: u32, n: u64) -> Vec<u8> {
        el(id, &n.to_be_bytes())
    }

    /// A minimal Matroska header: HEVC 3840x1600 PQ video, Spanish E-AC-3
    /// 5.1, English DTS-HD (lossless id) 7.1 and a forced Spanish subtitle.
    pub(crate) fn sample_mkv() -> Vec<u8> {
        let mut colour = uel(TRANSFER, 16);
        colour.extend(el(MASTERING, &[]));
        let mut video = uel(PIXEL_WIDTH, 3840);
        video.extend(uel(PIXEL_HEIGHT, 1600));
        video.extend(el(COLOUR, &colour));
        let mut v = uel(TRACK_TYPE, 1);
        v.extend(el(CODEC_ID, b"V_MPEGH/ISO/HEVC"));
        v.extend(el(VIDEO, &video));
        let mut a1 = uel(TRACK_TYPE, 2);
        a1.extend(el(CODEC_ID, b"A_EAC3"));
        a1.extend(el(LANGUAGE, b"spa"));
        a1.extend(el(AUDIO, &uel(CHANNELS, 6)));
        let mut a2 = uel(TRACK_TYPE, 2);
        a2.extend(el(CODEC_ID, b"A_DTS/LOSSLESS"));
        a2.extend(el(LANGUAGE_BCP47, b"en-US"));
        a2.extend(el(AUDIO, &uel(CHANNELS, 8)));
        let mut s = uel(TRACK_TYPE, 17);
        s.extend(el(CODEC_ID, b"S_HDMV/PGS"));
        s.extend(el(LANGUAGE, b"spa"));
        s.extend(uel(FLAG_FORCED, 1));
        let mut tracks = el(TRACK_ENTRY, &v);
        tracks.extend(el(TRACK_ENTRY, &a1));
        tracks.extend(el(TRACK_ENTRY, &a2));
        tracks.extend(el(TRACK_ENTRY, &s));
        let mut segment = el(0xEC, &[0; 16]); // Void
        segment.extend(el(TRACKS, &tracks));
        segment.extend(el(CLUSTER, &[0; 32]));
        let mut file = el(EBML, &el(0x4282, b"matroska")); // DocType
        file.extend(el(SEGMENT, &segment));
        file
    }

    #[test]
    fn matroska_tracks() {
        let s = matroska(&mut std::io::Cursor::new(sample_mkv())).expect("snapshot");
        let d = super::super::gather(&s, "x", false, super::super::MiSource::Native);
        assert_eq!(d.video_format(), "2160p");
        assert_eq!(d.video_codec, "h265");
        assert_eq!(d.hdr_format, "HDR10");
        assert_eq!(d.audio_codec_list(), vec!["EAC3", "DTSHD-MA"]);
        assert_eq!(d.audio_channel_list(), vec!["6ch", "8ch"]);
        assert_eq!(d.audio_language_list(), vec!["spa", "eng"]);
        assert_eq!(d.subtitles.len(), 1);
        assert!(d.subtitles[0].forced);
    }

    #[test]
    fn matroska_tracks_through_seek_head() {
        // Tracks after the first cluster, found through the SeekHead
        let mut tracks = Vec::new();
        let mut a = uel(TRACK_TYPE, 2);
        a.extend(el(CODEC_ID, b"A_AC3"));
        a.extend(el(AUDIO, &uel(CHANNELS, 2)));
        tracks.extend(el(TRACK_ENTRY, &a));
        let cluster = el(CLUSTER, &[0; 64]);
        let seek_head_len = el(
            SEEK_HEAD,
            &el(
                SEEK,
                &[el(SEEK_ID, &TRACKS.to_be_bytes()), uel(SEEK_POSITION, 0)].concat(),
            ),
        )
        .len();
        let pos = (seek_head_len + cluster.len()) as u64;
        let seek_head = el(
            SEEK_HEAD,
            &el(
                SEEK,
                &[el(SEEK_ID, &TRACKS.to_be_bytes()), uel(SEEK_POSITION, pos)].concat(),
            ),
        );
        let mut segment = seek_head;
        segment.extend(cluster);
        segment.extend(el(TRACKS, &tracks));
        let mut file = el(EBML, &[]);
        file.extend(el(SEGMENT, &segment));
        let s = matroska(&mut std::io::Cursor::new(file)).expect("snapshot");
        let d = super::super::gather(&s, "Movie.english", false, super::super::MiSource::Native);
        assert_eq!(d.audio_codec_list(), vec!["AC3"]);
        // Matroska's default language when the element is absent
        assert_eq!(d.audio_language_list(), vec!["eng"]);
    }

    fn mbox(typ: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
        v.extend_from_slice(typ);
        v.extend_from_slice(body);
        v
    }

    #[test]
    fn mp4_tracks() {
        // video: avc1 1920x1080
        let mut vse = vec![0u8; 78];
        vse[24..26].copy_from_slice(&1920u16.to_be_bytes());
        vse[26..28].copy_from_slice(&1080u16.to_be_bytes());
        let vstsd = [vec![0u8; 8], mbox(b"avc1", &vse)].concat();
        let mut vmdhd = vec![0u8; 24];
        let packed: u16 = ((u16::from(b'u') - 0x60) << 10)
            | ((u16::from(b'n') - 0x60) << 5)
            | (u16::from(b'd') - 0x60);
        vmdhd[20..22].copy_from_slice(&packed.to_be_bytes());
        let vtrak = mbox(
            b"trak",
            &mbox(
                b"mdia",
                &[
                    mbox(b"mdhd", &vmdhd),
                    mbox(b"hdlr", &[0, 0, 0, 0, 0, 0, 0, 0, b'v', b'i', b'd', b'e']),
                    mbox(b"minf", &mbox(b"stbl", &mbox(b"stsd", &vstsd))),
                ]
                .concat(),
            ),
        );
        // audio: ec-3 5.1 with JOC, Spanish
        let mut ase = vec![0u8; 28];
        ase[16..18].copy_from_slice(&2u16.to_be_bytes());
        // dec3: data_rate/num_ind_sub=0 | fscod bsid res asvc bsmod acmod=7 lfeon=1 | res num_dep_sub=0 res | ext flag
        let dec3 = [0x00, 0x00, 0x20, 0x0F, 0x00, 0x01, 0x10];
        let ase = [ase, mbox(b"dec3", &dec3)].concat();
        let astsd = [vec![0u8; 8], mbox(b"ec-3", &ase)].concat();
        let mut amdhd = vec![0u8; 24];
        let packed: u16 = ((u16::from(b's') - 0x60) << 10)
            | ((u16::from(b'p') - 0x60) << 5)
            | (u16::from(b'a') - 0x60);
        amdhd[20..22].copy_from_slice(&packed.to_be_bytes());
        let atrak = mbox(
            b"trak",
            &mbox(
                b"mdia",
                &[
                    mbox(b"mdhd", &amdhd),
                    mbox(b"hdlr", &[0, 0, 0, 0, 0, 0, 0, 0, b's', b'o', b'u', b'n']),
                    mbox(b"minf", &mbox(b"stbl", &mbox(b"stsd", &astsd))),
                ]
                .concat(),
            ),
        );
        let file = [
            mbox(b"ftyp", b"isom"),
            mbox(b"mdat", &[0; 100]),
            mbox(b"moov", &[vtrak, atrak].concat()),
        ]
        .concat();
        let s = mp4(&mut std::io::Cursor::new(file)).expect("snapshot");
        let d = super::super::gather(&s, "x", false, super::super::MiSource::Native);
        assert_eq!(d.video_format(), "1080p");
        assert_eq!(d.video_codec, "h264");
        assert_eq!(d.audio_codec_list(), vec!["Atmos"]);
        assert_eq!(d.audio_channel_list(), vec!["6ch"]);
        assert_eq!(d.audio_language_list(), vec!["spa"]);
    }
}
