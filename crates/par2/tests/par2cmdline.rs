//! Interoperability tests against real `par2cmdline` (when installed on PATH).
//!
//! Generates PAR 2.0 volumes using `StreamingPar2`, verifies them with
//! `par2 verify`, intentionally corrupts multiple full slices (simulating
//! lost Usenet segments), repairs with `par2 repair`, and asserts bit-for-bit
//! identity with the original file.

use bytes::Bytes;
use reborn_par2::{Par2Config, StreamingPar2};
use std::process::Command;

fn par2_bin() -> Option<&'static str> {
    ["par2", "par2cmdline"]
        .into_iter()
        .find(|&bin| Command::new(bin).arg("-V").output().is_ok())
}

#[test]
fn real_par2cmdline_verifies_and_repairs_corrupted_slices() {
    let Some(par2) = par2_bin() else {
        eprintln!("skipping par2cmdline interop test: `par2` not on PATH");
        return;
    };

    let dir = tempfile::tempdir().unwrap();
    let file_name = "k2v9qmzt4h8p3n6w1r5y7c0b2d.mkv";
    // ~5.3 MiB (odd size, non-multiple of segment_size 700 KiB)
    let size = 5 * 1024 * 1024 + 321_987;
    let mut original = vec![0u8; size];
    for (i, b) in original.iter_mut().enumerate() {
        *b = ((i.wrapping_mul(131) ^ (i >> 7) ^ (i >> 13)) & 0xFF) as u8;
    }

    let file_path = dir.path().join(file_name);
    std::fs::write(&file_path, &original).unwrap();

    // 2. Corrupt 3 distinct slices (including the partial final slice) to
    // exercise full multi-exponent GF(2^16) Vandermonde recovery, not just XOR.
    let seg_size = 200_000u64;
    let cfg = Par2Config {
        redundancy_percent: 15,
        max_ram_bytes: Some(32 * 1024 * 1024),
    };
    let mut enc = StreamingPar2::new(file_name.into(), 1, size as u64, seg_size, cfg).unwrap();
    let plan = enc.plan();
    assert!(
        plan.recovery_slices >= 4,
        "need >= 4 recovery slices for multi-slice repair"
    );
    for chunk in original.chunks(seg_size as usize) {
        enc.push_bytes(Bytes::copy_from_slice(chunk));
    }
    let volumes = enc.finish().unwrap();
    assert!(volumes.len() >= 3);
    for vol in &volumes {
        std::fs::write(dir.path().join(&vol.file_name), vol.to_vec()).unwrap();
    }
    let index_path = dir.path().join(&volumes[0].file_name);

    // 1. Clean verify must succeed with exit code 0.
    let verify = Command::new(par2)
        .arg("verify")
        .arg("-q")
        .arg(&index_path)
        .output()
        .unwrap();
    assert!(
        verify.status.success(),
        "par2 verify failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&verify.stdout),
        String::from_utf8_lossy(&verify.stderr)
    );

    // 2. Corrupt 3 full slices (slice 0, slice 4, and the odd final slice).
    let mut damaged = original.clone();
    damaged[0..seg_size as usize].fill(0xAA);
    damaged[4 * seg_size as usize..5 * seg_size as usize].fill(0x00);
    let last_start = (plan.input_slices - 1) * plan.slice_size;
    damaged[last_start..].fill(0x55);
    std::fs::write(&file_path, &damaged).unwrap();

    // 3. Repair with real par2cmdline (even after deleting the .par2 index to
    // verify embedded metadata in the recovery volumes works!).
    std::fs::remove_file(&index_path).unwrap();
    let repair = Command::new(par2)
        .arg("repair")
        .arg("-q")
        .arg(dir.path().join(&volumes[1].file_name))
        .output()
        .unwrap();
    assert!(
        repair.status.success(),
        "par2 repair failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&repair.stdout),
        String::from_utf8_lossy(&repair.stderr)
    );

    // 4. Repaired file must be 100% bit-for-bit identical to original!
    let repaired = std::fs::read(&file_path).unwrap();
    assert_eq!(repaired.len(), original.len());
    assert_eq!(
        repaired, original,
        "repaired file must match original bit-for-bit"
    );
}

/// Real-file release benchmark & repair test against `par2cmdline`.
/// Run with:
/// `REBORN_PAR2_REAL_FILE=/path/to/video.mkv cargo test --release -p reborn-par2 --test par2cmdline real_file_benchmark_and_repair -- --ignored --nocapture`
#[test]
#[ignore = "manual benchmark on a real file via REBORN_PAR2_REAL_FILE"]
fn real_file_benchmark_and_repair() {
    let par2 = par2_bin().expect("par2cmdline must be on PATH");
    let src_path = std::env::var("REBORN_PAR2_REAL_FILE").expect("set REBORN_PAR2_REAL_FILE");
    let original = std::fs::read(&src_path).unwrap();
    let seg_size = 716_800u64;
    let cfg = Par2Config::default(); // 5%, machine-sized auto max RAM

    let dir = tempfile::tempdir().unwrap();
    let pub_name = "k2v9qmzt4h8p3n6w1r5y7c0b2d.mkv";
    let file_path = dir.path().join(pub_name);
    std::fs::write(&file_path, &original).unwrap();

    let t0 = std::time::Instant::now();
    let mut enc =
        StreamingPar2::new(pub_name.into(), 1, original.len() as u64, seg_size, cfg).unwrap();
    let plan = enc.plan();
    for chunk in original.chunks(seg_size as usize) {
        enc.push_bytes(Bytes::copy_from_slice(chunk));
    }
    let volumes = enc.finish().unwrap();
    let elapsed = t0.elapsed();
    let mb_s = (original.len() as f64 / (1024.0 * 1024.0)) / elapsed.as_secs_f64();
    let par2_bytes: u64 = volumes.iter().map(reborn_par2::Par2Volume::len).sum();

    println!(
        "FILE={src_path} size={} B slices={}x{} B recovery={} ({:.2} MiB RAM) volumes={} par2_total={} B time={:.1} ms throughput={:.1} MiB/s",
        original.len(),
        plan.input_slices,
        plan.slice_size,
        plan.recovery_slices,
        plan.ram_bytes() as f64 / (1024.0 * 1024.0),
        volumes.len(),
        par2_bytes,
        elapsed.as_secs_f64() * 1000.0,
        mb_s
    );

    for vol in &volumes {
        std::fs::write(dir.path().join(&vol.file_name), vol.to_vec()).unwrap();
    }
    let index_path = dir.path().join(&volumes[0].file_name);

    // Verify clean file first.
    let v = Command::new(par2)
        .args(["verify", "-q"])
        .arg(&index_path)
        .output()
        .unwrap();
    assert!(
        v.status.success(),
        "verify failed: {}",
        String::from_utf8_lossy(&v.stderr)
    );

    // Destroy up to 3 full slices (simulating peering loss of multiple Usenet articles).
    let corrupt_slices = plan.recovery_slices.min(3);
    let mut damaged = original.clone();
    for s in 0..corrupt_slices {
        let off = (s * 5 + 1).min(plan.input_slices - 1) * plan.slice_size;
        let end = (off + plan.slice_size).min(damaged.len());
        damaged[off..end].fill(0x00);
    }
    std::fs::write(&file_path, &damaged).unwrap();

    // Repair with real par2cmdline!
    let r = Command::new(par2)
        .args(["repair", "-q"])
        .arg(&index_path)
        .output()
        .unwrap();
    assert!(
        r.status.success(),
        "repair failed: {}",
        String::from_utf8_lossy(&r.stderr)
    );
    assert_eq!(
        std::fs::read(&file_path).unwrap(),
        original,
        "repaired real file must be 100% bit-for-bit identical"
    );
    println!(
        "REPAIR OK: {corrupt_slices} destroyed slices ({} B lost) restored 100% bit-for-bit!",
        corrupt_slices * plan.slice_size
    );
}
