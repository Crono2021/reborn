//! Shared NNTP implementation for worker checks and the coordinator fallback.

use crate::{NntpConfig, NntpConnection, NntpError, availability::stat_all};
use reborn_protocol::{
    FINGERPRINT_GROUPS, REPLICA_MAX_CONNECTIONS, ReplicaBody, ReplicaBodyStatus, ReplicaResult,
    ReplicaSample, ReplicaSegment, SpoolFingerprint,
};
use std::collections::HashMap;
use std::time::Instant;

/// Local seed domains only. A reseller can also join by its GROUP fingerprint.
/// https://4usenet.com/guides/usenet-backbone-map
/// https://datahoarder.io/usenet-backbone-map/
pub fn known_highwinds(host: &str) -> bool {
    const DOMAINS: [&str; 6] = [
        "newshosting.com",
        "easynews.com",
        "usenetserver.com",
        "astraweb.com",
        "newsgroupninja.com",
        "fastusenet.org",
    ];
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    DOMAINS
        .iter()
        .any(|d| host == *d || host.strip_suffix(d).is_some_and(|p| p.ends_with('.')))
}

pub async fn fingerprint(
    cfg: &NntpConfig,
    account_id: String,
) -> Result<SpoolFingerprint, NntpError> {
    let mut conn = NntpConnection::connect(cfg).await?;
    let mut high = [None; FINGERPRINT_GROUPS.len()];
    for (out, group) in high.iter_mut().zip(FINGERPRINT_GROUPS) {
        *out = conn.group_high(group).await?.filter(|&n| n > 0);
    }
    conn.quit().await;
    let known = known_highwinds(&cfg.host);
    if high.iter().flatten().count() < if known { 1 } else { 2 } {
        return Err(NntpError::Protocol("insufficient GROUP data".into()));
    }
    Ok(SpoolFingerprint {
        account_id,
        measured_at: reborn_core::now_unix(),
        high,
        known_highwinds: known,
    })
}

pub async fn check(
    cfg: &NntpConfig,
    segments: Vec<ReplicaSegment>,
    connections: usize,
) -> Result<ReplicaResult, NntpError> {
    let start = Instant::now();
    let ids: Vec<_> = segments.iter().map(|s| s.message_id.clone()).collect();
    let present = stat_all(cfg, &ids, connections.clamp(1, REPLICA_MAX_CONNECTIONS)).await?;
    let mut result = ReplicaResult::default();
    let mut targets = Vec::new();
    for (seg, present) in segments.iter().zip(present) {
        if !present {
            result.missing.push(seg.index);
        }
        if let Some(body) = &seg.body {
            if present {
                targets.push((seg, body));
            } else {
                result.samples.push(ReplicaSample {
                    index: seg.index,
                    status: ReplicaBodyStatus::Missing,
                });
            }
        }
    }
    if !targets.is_empty() {
        // Check first parts before later parts so they can establish a size
        // baseline within each shard. Bound the outstanding decoded body data.
        targets.sort_unstable_by_key(|(_, body)| (body.file, body.part));
        let mut conn = NntpConnection::connect(cfg).await?;
        let mut baselines = HashMap::new();
        for batch in targets.chunks(4) {
            let ids: Vec<_> = batch.iter().map(|(s, _)| s.message_id.as_str()).collect();
            for ((seg, target), raw) in batch.iter().zip(conn.body_pipelined(&ids).await?) {
                let status = match raw {
                    Ok(raw) if valid_part(target, &raw, &mut baselines) => ReplicaBodyStatus::Ok,
                    Ok(_) => ReplicaBodyStatus::Corrupt,
                    Err(NntpError::NotFound) => ReplicaBodyStatus::Missing,
                    Err(e) => return Err(e),
                };
                result.samples.push(ReplicaSample {
                    index: seg.index,
                    status,
                });
            }
        }
        conn.quit().await;
    }
    result.elapsed_ms = u32::try_from(start.elapsed().as_millis()).unwrap_or(u32::MAX);
    Ok(result)
}

fn valid_part(target: &ReplicaBody, raw: &[u8], baselines: &mut HashMap<u32, (u64, u64)>) -> bool {
    let Ok(decoded) = reborn_yenc::decode_part_checked(raw) else {
        return false;
    };
    let len = decoded.data.len() as u64;
    let Some(end) = decoded.offset.checked_add(len) else {
        return false;
    };
    if (len == 0 && target.nzb_bytes > 0)
        || decoded.part.is_some_and(|part| part != target.part)
        || decoded.total.is_some_and(|total| total != target.total)
        || (target.total > 1 && decoded.part.is_none())
        || end > decoded.file_size
        || (target.part == 1 && decoded.offset != 0)
        || (target.part == target.total && end != decoded.file_size)
    {
        return false;
    }
    if target.part == 1 {
        baselines.insert(target.file, (len, decoded.file_size));
    } else if let Some(&(part_len, file_size)) = baselines.get(&target.file) {
        return file_size == decoded.file_size
            && decoded.offset == u64::from(target.part - 1).saturating_mul(part_len)
            && (target.part == target.total || len == part_len);
    }
    true
}
