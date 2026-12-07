use aes::Aes256;
use aes::cipher::{Block, BlockModeEncrypt, KeyIvInit};
use flate2::Compression;
use flate2::write::DeflateEncoder;
use reborn_core::Secret;
use reborn_nntp::{Article, NntpConfig, NntpConnection};
use reborn_nzb::{Nzb, NzbFile, Segment};
use reborn_testkit::nntp_server::{MockNntp, MockNntpConfig};
use reborn_transfer::{TransferControl, verify};
use reborn_worker::WorkerContext;
use reborn_worker::config::{Paths, UsenetProfile, UsenetRole, WorkerConfig};
use reborn_worker::secrets::{MemorySecretStore, SecretStore, names};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::sync::Arc;

fn enc_id(id: u32) -> Vec<u8> {
    let b = id.to_be_bytes();
    let i = b.iter().position(|&x| x != 0).unwrap_or(3);
    b[i..].to_vec()
}

fn enc_sz(len: usize) -> Vec<u8> {
    for w in 1usize..=8 {
        if (len as u64) <= (1u64 << (7 * w)) - 2 {
            let v = (1u64 << (7 * w)) | (len as u64);
            return (0..w)
                .map(|i| ((v >> (8 * (w - 1 - i))) & 0xFF) as u8)
                .collect();
        }
    }
    unreachable!()
}

fn ebml_elem(id: u32, payload: &[u8]) -> Vec<u8> {
    [enc_id(id), enc_sz(payload.len()), payload.to_vec()].concat()
}

fn sample_mkv(title: &str) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let ebml = ebml_elem(0x1A45_DFA3, &ebml_elem(0x4282, b"matroska"));
    let info_body = [
        ebml_elem(0x7BA9, title.as_bytes()),
        ebml_elem(0x4D80, b"libebml v1.4.5"),
        ebml_elem(0x5741, b"mkvmerge v86.0"),
        ebml_elem(0x73A4, &[0xBB; 16]),
    ]
    .concat();
    let info_crc = crc32fast::hash(&info_body);
    let info = ebml_elem(
        0x1549_A966,
        &[ebml_elem(0xBF, &info_crc.to_le_bytes()), info_body].concat(),
    );
    let tracks = ebml_elem(0x1654_AE6B, b"VIDEO_HEVC_AUDIO_SPANISH");
    let cluster = ebml_elem(0x1F43_B675, &vec![0x5Au8; 150_000]);
    let mkv = [
        ebml,
        ebml_elem(
            0x1853_8067,
            &[info, tracks.clone(), cluster.clone()].concat(),
        ),
    ]
    .concat();
    (mkv, tracks, cluster)
}

async fn post_yenc_file(
    cfg: &NntpConfig,
    data: &[u8],
    part_size: usize,
    subject_name: &str,
    tag: &str,
) -> NzbFile {
    let mut conn = NntpConnection::connect(cfg).await.unwrap();
    let total = data.len().div_ceil(part_size);
    let mut segments = Vec::with_capacity(total);
    for (idx, chunk) in data.chunks(part_size).enumerate() {
        let part_num = (idx + 1) as u32;
        let offset = (idx * part_size) as u64;
        let yenc_name = format!("obf-{tag}-{part_num:03}");
        let mut body = Vec::new();
        reborn_yenc::encode_part(
            chunk,
            &reborn_yenc::PartHeader {
                name: &yenc_name,
                part: part_num,
                total: total as u32,
                file_size: data.len() as u64,
                offset,
                file_crc32: None,
                line_len: reborn_yenc::DEFAULT_LINE_LEN,
            },
            &mut body,
        )
        .unwrap();
        let msg_id = format!("{tag}-{part_num}@mock.example");
        let article = Article::new(
            "poster@mock.example",
            &["alt.binaries.misc".into()],
            &format!("[{tag}] {part_num}/{total}"),
            &msg_id,
            body,
        )
        .unwrap();
        conn.post(&article).await.unwrap();
        segments.push(Segment {
            bytes: chunk.len() as u64,
            number: part_num,
            message_id: msg_id,
        });
    }
    conn.quit().await;
    NzbFile {
        poster: "poster@mock.example".into(),
        date: 1_795_817_840,
        subject: format!("[1/5] - \"{subject_name}\" yEnc (1/{total})"),
        groups: vec!["alt.binaries.misc".into()],
        segments,
    }
}

fn worker_for(home: &std::path::Path, port: u16) -> WorkerContext {
    let mut cfg = WorkerConfig {
        usenet_profiles: vec![UsenetProfile {
            name: "main".into(),
            host: "127.0.0.1".into(),
            port,
            tls: false,
            username: Some("user".into()),
            max_connections: 4,
            usage_percent: 100,
            newsgroups: vec!["alt.binaries.test".into()],
            segment_size: reborn_core::ByteSize(64 * 1024),
            ca_pem: None,
            role: Some(UsenetRole::Both),
        }],
        active_usenet_profile: Some("main".into()),
        ..Default::default()
    };
    cfg.par2.redundancy_percent = 5;
    let secrets = Arc::new(MemorySecretStore::default());
    secrets
        .set(&names::usenet_password("main"), &Secret::new("pass"))
        .unwrap();
    WorkerContext::open(Paths::under(home), cfg, secrets).unwrap()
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

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    let mut kb = [0u8; 64];
    if key.len() > 64 {
        kb[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        kb[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5Cu8; 64];
    for i in 0..64 {
        ipad[i] ^= kb[i];
        opad[i] ^= kb[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let ih = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(ih);
    outer.finalize().into()
}

fn rar5_derive(pw: &[u8], salt: &[u8; 16], kdf_count: u8) -> ([u8; 32], [u8; 8], [u8; 4]) {
    let iters = 1u32 << kdf_count;
    let mut sb = [0u8; 20];
    sb[..16].copy_from_slice(salt);
    sb[19] = 1;
    let mut u = hmac_sha256(pw, &sb);
    let mut t = u;
    for _ in 1..iters {
        u = hmac_sha256(pw, &u);
        for i in 0..32 {
            t[i] ^= u[i];
        }
    }
    let key = t;
    for _ in 0..32 {
        u = hmac_sha256(pw, &u);
        for i in 0..32 {
            t[i] ^= u[i];
        }
    }
    let mut chk = [0u8; 8];
    for (i, &b) in t.iter().enumerate() {
        chk[i % 8] ^= b;
    }
    let csum: [u8; 4] = Sha256::digest(chk)[..4].try_into().unwrap();
    (key, chk, csum)
}

fn aes256_enc(key: &[u8; 32], iv: &[u8; 16], plain: &[u8]) -> Vec<u8> {
    let plen = plain.len().div_ceil(16).max(1) * 16;
    let mut padded = vec![0u8; plen];
    padded[..plain.len()].copy_from_slice(plain);
    let mut enc = cbc::Encryptor::<Aes256>::new(key.into(), iv.into());
    let mut out = Vec::with_capacity(plen);
    for &arr in padded.as_chunks::<16>().0 {
        let mut b = Block::<cbc::Encryptor<Aes256>>::from(arr);
        enc.encrypt_block(&mut b);
        out.extend_from_slice(&b);
    }
    out
}

fn rar5_block(body: &[u8]) -> Vec<u8> {
    let mut inner = Vec::new();
    write_vint(&mut inner, body.len() as u64);
    inner.extend_from_slice(body);
    let crc = crc32fast::hash(&inner);
    let mut raw = Vec::with_capacity(4 + inner.len());
    raw.extend_from_slice(&crc.to_le_bytes());
    raw.extend_from_slice(&inner);
    raw
}

fn build_encrypted_rar5_split(inner_name: &str, payload: &[u8], pw: &str) -> Vec<Vec<u8>> {
    let kdf_count = 6u8;
    let salt = [0x51u8; 16];
    let iv = [0x71u8; 16];
    let (key, chk, csum) = rar5_derive(pw.as_bytes(), &salt, kdf_count);
    // Encrypt the full payload as one continuous AES-256-CBC stream, then slice
    // ciphertext across 3 volumes at arbitrary non-16-byte-aligned cuts (exact WinRAR layout).
    let full_ct = aes256_enc(&key, &iv, payload);
    let c1 = full_ct.len() / 3 + 5;
    let c2 = (full_ct.len() * 2) / 3 + 3;
    let slices = [&full_ct[..c1], &full_ct[c1..c2], &full_ct[c2..]];

    let mut rec = Vec::new();
    write_vint(&mut rec, 0x01);
    write_vint(&mut rec, 0);
    write_vint(&mut rec, 0x0001);
    rec.push(kdf_count);
    rec.extend_from_slice(&salt);
    rec.extend_from_slice(&iv);
    rec.extend_from_slice(&chk);
    rec.extend_from_slice(&csum);
    let mut extra = Vec::new();
    write_vint(&mut extra, rec.len() as u64);
    extra.extend_from_slice(&rec);

    let mut vols = Vec::new();
    for (vi, ct) in slices.iter().enumerate() {
        let mut vol = reborn_worker::rar::RAR5_MAGIC.to_vec();
        let mut main = Vec::new();
        write_vint(&mut main, 1);
        write_vint(&mut main, 0);
        write_vint(&mut main, 0x0001 | 0x0002);
        write_vint(&mut main, vi as u64);
        vol.extend_from_slice(&rar5_block(&main));

        let mut fh = Vec::new();
        write_vint(&mut fh, 2);
        let mut flags = 0x0001u64 | 0x0002u64;
        if vi > 0 {
            flags |= 0x0008;
        }
        if vi + 1 < slices.len() {
            flags |= 0x0010;
        }
        write_vint(&mut fh, flags);
        write_vint(&mut fh, extra.len() as u64);
        write_vint(&mut fh, ct.len() as u64);
        write_vint(&mut fh, 0);
        write_vint(&mut fh, payload.len() as u64);
        write_vint(&mut fh, 0);
        write_vint(&mut fh, 0); // store
        write_vint(&mut fh, 0);
        write_vint(&mut fh, inner_name.len() as u64);
        fh.extend_from_slice(inner_name.as_bytes());
        fh.extend_from_slice(&extra);
        vol.extend_from_slice(&rar5_block(&fh));
        vol.extend_from_slice(ct);

        let mut end = Vec::new();
        write_vint(&mut end, 5);
        write_vint(&mut end, 0);
        write_vint(&mut end, u64::from(vi + 1 < slices.len()));
        vol.extend_from_slice(&rar5_block(&end));
        vols.push(vol);
    }
    vols
}

fn build_zip_archive(inner_name: &str, plain: &[u8], deflate: bool) -> Vec<u8> {
    let method: u16 = if deflate { 8 } else { 0 };
    let packed = if deflate {
        let mut enc = DeflateEncoder::new(Vec::new(), Compression::default());
        enc.write_all(plain).unwrap();
        enc.finish().unwrap()
    } else {
        plain.to_vec()
    };
    let crc = crc32fast::hash(plain);
    let mut out = Vec::new();
    out.extend_from_slice(&reborn_worker::zip::ZIP_LOCAL_MAGIC);
    out.extend_from_slice(&20u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&method.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&crc.to_le_bytes());
    out.extend_from_slice(&(packed.len() as u32).to_le_bytes());
    out.extend_from_slice(&(plain.len() as u32).to_le_bytes());
    out.extend_from_slice(&(inner_name.len() as u16).to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(inner_name.as_bytes());
    out.extend_from_slice(&packed);

    let cd_off = out.len() as u32;
    let mut cd = Vec::new();
    cd.extend_from_slice(&0x0201_4B50u32.to_le_bytes());
    cd.extend_from_slice(&20u16.to_le_bytes());
    cd.extend_from_slice(&20u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&method.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&crc.to_le_bytes());
    cd.extend_from_slice(&(packed.len() as u32).to_le_bytes());
    cd.extend_from_slice(&(plain.len() as u32).to_le_bytes());
    cd.extend_from_slice(&(inner_name.len() as u16).to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u16.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(&0u32.to_le_bytes());
    cd.extend_from_slice(inner_name.as_bytes());
    let cd_sz = cd.len() as u32;
    out.extend_from_slice(&cd);

    out.extend_from_slice(&0x0605_4B50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&cd_sz.to_le_bytes());
    out.extend_from_slice(&cd_off.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[tokio::test]
async fn local_nzb_encrypted_split_rar5_republishes_sanitized_mkv() {
    let server = MockNntp::start(MockNntpConfig::default()).await;
    let nntp_cfg = NntpConfig::new("127.0.0.1", server.addr.port(), false)
        .with_credentials("user", Secret::new("pass"));

    let (mkv, tracks, cluster) = sample_mkv("Dune.Part.Three.2026-SCENE");
    let pw = "SceneRar5Pass2026";
    let vols = build_encrypted_rar5_split("Dune.Part.Three.2026.mkv", &mkv, pw);

    let f1 = post_yenc_file(&nntp_cfg, &vols[0], 20_000, "Dune.2026.part01.rar", "r1").await;
    let f2 = post_yenc_file(&nntp_cfg, &vols[1], 20_000, "Dune.2026.part02.rar", "r2").await;
    let f3 = post_yenc_file(&nntp_cfg, &vols[2], 20_000, "Dune.2026.part03.rar", "r3").await;
    let par = post_yenc_file(
        &nntp_cfg,
        b"PAR2\0PKTdummy-par2",
        20_000,
        "Dune.2026.par2",
        "rp",
    )
    .await;

    let nzb = Nzb {
        meta: vec![("password".into(), pw.into())],
        files: vec![f3, f1, f2, par], // intentionally out of order
    };
    let home = tempfile::tempdir().unwrap();
    let nzb_path = home.path().join("Dune.2026.nzb");
    std::fs::write(&nzb_path, nzb.to_xml().unwrap()).unwrap();

    let ctx = worker_for(home.path(), server.addr.port());
    let job = ctx
        .run_link(nzb_path.to_str().unwrap(), &TransferControl::new(), None, 2)
        .await
        .unwrap();

    assert_eq!(job.outcome.files.len(), 1);
    assert_eq!(
        job.outcome.files[0].record.original_name,
        "Dune.Part.Three.2026.mkv"
    );
    assert_eq!(job.outcome.files[0].record.size, mkv.len() as u64);
    assert_eq!(
        job.outcome.files[0]
            .media_info
            .as_ref()
            .unwrap()
            .container_title,
        "Dune.Part.Three.2026-SCENE"
    );

    let pub_nzb = Nzb::parse(&std::fs::read(&job.nzb_path).unwrap()).unwrap();
    let mut rebuilt = Vec::new();
    let dl = verify::download_file(&nntp_cfg, &pub_nzb.files[0], Some(&mut rebuilt))
        .await
        .unwrap();
    assert_eq!(rebuilt.len(), mkv.len());
    assert_eq!(dl.sha256, job.outcome.manifest.files[0].sha256);
    let text = String::from_utf8_lossy(&rebuilt);
    assert!(!text.contains("Dune.Part.Three.2026-SCENE"));
    assert!(
        rebuilt
            .windows(tracks.len())
            .any(|w| w == tracks.as_slice())
    );
    assert!(
        rebuilt
            .windows(cluster.len())
            .any(|w| w == cluster.as_slice())
    );
}

#[tokio::test]
async fn local_nzb_split_zip_deflate_republishes_sanitized_mkv() {
    let server = MockNntp::start(MockNntpConfig::default()).await;
    let nntp_cfg = NntpConfig::new("127.0.0.1", server.addr.port(), false)
        .with_credentials("user", Secret::new("pass"));

    let (mkv, tracks, cluster) = sample_mkv("Blade.Runner.2099-ZIP");
    let zip = build_zip_archive("Blade.Runner.2099.mkv", &mkv, true);
    let cut = zip.len() / 2;

    let f1 = post_yenc_file(&nntp_cfg, &zip[..cut], 16_000, "BR2099.zip.001", "z1").await;
    let f2 = post_yenc_file(&nntp_cfg, &zip[cut..], 16_000, "BR2099.zip.002", "z2").await;

    let nzb = Nzb {
        meta: Vec::new(),
        files: vec![f2, f1],
    };
    let home = tempfile::tempdir().unwrap();
    let nzb_path = home.path().join("BR2099.nzb");
    std::fs::write(&nzb_path, nzb.to_xml().unwrap()).unwrap();

    let ctx = worker_for(home.path(), server.addr.port());
    let job = ctx
        .run_link(nzb_path.to_str().unwrap(), &TransferControl::new(), None, 2)
        .await
        .unwrap();

    assert_eq!(job.outcome.files.len(), 1);
    assert_eq!(
        job.outcome.files[0].record.original_name,
        "Blade.Runner.2099.mkv"
    );
    assert_eq!(job.outcome.files[0].record.size, mkv.len() as u64);
    assert_eq!(
        job.outcome.files[0]
            .media_info
            .as_ref()
            .unwrap()
            .container_title,
        "Blade.Runner.2099-ZIP"
    );

    let pub_nzb = Nzb::parse(&std::fs::read(&job.nzb_path).unwrap()).unwrap();
    let mut rebuilt = Vec::new();
    let dl = verify::download_file(&nntp_cfg, &pub_nzb.files[0], Some(&mut rebuilt))
        .await
        .unwrap();
    assert_eq!(rebuilt.len(), mkv.len());
    assert_eq!(dl.sha256, job.outcome.manifest.files[0].sha256);
    assert!(!String::from_utf8_lossy(&rebuilt).contains("Blade.Runner.2099-ZIP"));
    assert!(
        rebuilt
            .windows(tracks.len())
            .any(|w| w == tracks.as_slice())
    );
    assert!(
        rebuilt
            .windows(cluster.len())
            .any(|w| w == cluster.as_slice())
    );
}
