//! Real-file tests using actual `ffmpeg`-muxed MKVs, faststart MP4s,
//! non-faststart (trailing-`moov`) MP4s, and extensionless random-named copies.
//!
//! Tests both `probe_file`, zero-disk chunked `StreamProbe`, and magic-byte
//! extension sniffing (`sniff_video_ext`).

use reborn_media::probe::{StreamProbe, probe_file, sniff_video_ext};
use reborn_media::{MediaProbeInfo, ProbeSource};
use std::path::Path;
use std::process::Command;

fn has_ffmpeg() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_ok_and(|o| o.status.success())
}

fn run_ffmpeg(args: &[&str]) {
    let out = Command::new("ffmpeg")
        .args(["-hide_banner", "-loglevel", "error", "-y"])
        .args(args)
        .output()
        .expect("spawn ffmpeg");
    assert!(
        out.status.success(),
        "ffmpeg failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn stream_probe_file(path: &Path, chunk_size: usize) -> MediaProbeInfo {
    let bytes = std::fs::read(path).expect("read");
    let stem = path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut probe = StreamProbe::new(stem);
    for chunk in bytes.chunks(chunk_size) {
        probe.push(chunk);
    }
    probe.finish().expect("stream probe result")
}

#[test]
fn real_ffmpeg_mkv_mp4_faststart_trailing_moov_and_extensionless() {
    if !has_ffmpeg() {
        eprintln!("ffmpeg not installed on PATH; skipping real container test");
        return;
    }

    let dir = tempfile::tempdir().expect("tmp");
    let root = dir.path();

    // 1. Real MKV: 1280x720 H.264 + Spanish AC-3 stereo + English AAC stereo + embedded Title + 12s duration
    let mkv = root.join("real_movie.mkv");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=12:size=1280x720:rate=24",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=12",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=880:duration=12",
        "-map",
        "0:v:0",
        "-map",
        "1:a:0",
        "-map",
        "2:a:0",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-c:a:0",
        "ac3",
        "-ac:a:0",
        "2",
        "-metadata:s:a:0",
        "language=spa",
        "-c:a:1",
        "aac",
        "-ac:a:1",
        "2",
        "-metadata:s:a:1",
        "language=eng",
        "-metadata",
        "title=Inception (2010)",
        mkv.to_str().unwrap(),
    ]);

    assert_eq!(sniff_video_ext(&mkv), Some("mkv"));
    let file_info = probe_file(&mkv).expect("mkv probe_file");
    let stream_info = stream_probe_file(&mkv, 4096);
    for info in [&file_info, &stream_info] {
        assert_eq!(info.source, ProbeSource::Native);
        assert_eq!((info.width, info.height), (1280, 720));
        assert_eq!(info.video_format(), "720p");
        assert_eq!(info.video_codec, "h264");
        assert_eq!(info.container_title, "Inception (2010)");
        let dur = info.duration_secs.expect("mkv duration");
        assert!((11..=13).contains(&dur), "unexpected mkv duration: {dur}");
        assert_eq!(info.audio.len(), 2, "audio tracks: {:?}", info.audio);
        assert_eq!(info.audio_language_list(), vec!["spa", "eng"]);
        assert_eq!(info.audio_codec_list(), vec!["AC3", "AAC"]);
    }

    // 2. Real faststart MP4 (`moov` at beginning): 1920x1080 H.264 + Spanish AAC + embedded Title
    let mp4_fast = root.join("faststart.mp4");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=8:size=1920x1080:rate=24",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:duration=8",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-c:a",
        "aac",
        "-ac",
        "2",
        "-metadata:s:a:0",
        "language=spa",
        "-metadata",
        "title=Interstellar (2014)",
        "-movflags",
        "+faststart",
        mp4_fast.to_str().unwrap(),
    ]);

    assert_eq!(sniff_video_ext(&mp4_fast), Some("mp4"));
    let fast_file = probe_file(&mp4_fast).expect("faststart probe_file");
    let fast_stream = stream_probe_file(&mp4_fast, 1024);
    for info in [&fast_file, &fast_stream] {
        assert_eq!(info.source, ProbeSource::Native);
        assert_eq!((info.width, info.height), (1920, 1080));
        assert_eq!(info.video_format(), "1080p");
        assert_eq!(info.video_codec, "h264");
        assert_eq!(info.container_title, "Interstellar (2014)");
        let dur = info.duration_secs.expect("mp4 faststart duration");
        assert!((7..=9).contains(&dur), "unexpected mp4 duration: {dur}");
        assert_eq!(info.audio_language_list(), vec!["spa"]);
        assert_eq!(info.audio_codec_list(), vec!["AAC"]);
    }

    // 3. Real non-faststart MP4 (`moov` AFTER `mdat`): tests zero-RAM mdat skipping in StreamProbe!
    let mp4_tail = root.join("trailing_moov.mp4");
    run_ffmpeg(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=duration=10:size=1280x720:rate=24",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=520:duration=10",
        "-c:v",
        "libx264",
        "-preset",
        "ultrafast",
        "-c:a",
        "aac",
        "-ac",
        "2",
        "-metadata:s:a:0",
        "language=eng",
        "-metadata",
        "title=The Matrix (1999)",
        mp4_tail.to_str().unwrap(),
    ]);

    let tail_file = probe_file(&mp4_tail).expect("trailing moov probe_file");
    let tail_stream = stream_probe_file(&mp4_tail, 777); // awkward chunk size to stress box boundary handling!
    for info in [&tail_file, &tail_stream] {
        assert_eq!(info.source, ProbeSource::Native);
        assert_eq!((info.width, info.height), (1280, 720));
        assert_eq!(info.video_codec, "h264");
        assert_eq!(info.container_title, "The Matrix (1999)");
        let dur = info.duration_secs.expect("mp4 trailing moov duration");
        assert!(
            (9..=11).contains(&dur),
            "unexpected tail mp4 duration: {dur}"
        );
        assert_eq!(info.audio_language_list(), vec!["eng"]);
    }

    // 4. Extensionless random-named copies (no extension at all & dot-year without video ext)
    let extless_mkv = root.join("k9x4m2p8q1z7a0b3");
    let extless_mp4 = root.join("The.Matrix.1999");
    std::fs::copy(&mkv, &extless_mkv).expect("copy mkv");
    std::fs::copy(&mp4_tail, &extless_mp4).expect("copy mp4");

    assert_eq!(sniff_video_ext(&extless_mkv), Some("mkv"));
    assert_eq!(sniff_video_ext(&extless_mp4), Some("mp4"));
    assert_eq!(
        probe_file(&extless_mkv)
            .expect("extless mkv")
            .container_title,
        "Inception (2010)"
    );
    assert_eq!(
        probe_file(&extless_mp4)
            .expect("extless mp4")
            .container_title,
        "The Matrix (1999)"
    );
    assert_eq!(
        reborn_media::parse::detect_clean_title_and_year("The.Matrix.1999"),
        ("The Matrix".into(), "1999".into())
    );
}
