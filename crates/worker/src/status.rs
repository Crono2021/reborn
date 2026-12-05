//! Live runtime status shown to the user (desktop Home, CLI `status`):
//! last error in plain categories, coordinator contact, network figures and
//! the AllDebrid premium expiry. Never holds secrets.

use crate::runner::WorkerError;
use reborn_protocol::NetworkOverview;
use reborn_transfer::TransferError;
use serde::Serialize;
use std::sync::Mutex;

/// Stable codes the UI translates into plain language.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorKind {
    /// The file changed or AllDebrid reported wrong data (size, name).
    SourceChanged,
    /// AllDebrid / hoster: link unavailable, expired, rate limited…
    Source,
    /// Usenet server: connection, timeouts, rejected posts.
    Usenet,
    /// Account problem (AllDebrid key, Usenet login, no posting permission).
    Account,
    /// Coordinator unreachable or rejected the worker.
    Coordinator,
    /// Missing configuration.
    Config,
    Other,
}

pub fn classify(e: &WorkerError) -> ErrorKind {
    if e.is_account_problem() {
        return ErrorKind::Account;
    }
    match e {
        WorkerError::NotConfigured(_) => ErrorKind::Config,
        WorkerError::AccountProblem(_) => ErrorKind::Account,
        WorkerError::Source(_) => ErrorKind::Source,
        WorkerError::Transfer(t) => match t {
            TransferError::SourceChanged(_) | TransferError::Truncated { .. } => {
                ErrorKind::SourceChanged
            }
            TransferError::Source(_) => ErrorKind::Source,
            TransferError::Nntp(_) => ErrorKind::Usenet,
            TransferError::Config(_) => ErrorKind::Config,
            _ => ErrorKind::Other,
        },
        _ => ErrorKind::Other,
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct LastError {
    pub at: i64,
    pub kind: ErrorKind,
    /// Redacted technical detail.
    pub message: String,
    /// True when the worker is retrying on its own.
    pub retrying: bool,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct StatusSnapshot {
    pub last_error: Option<LastError>,
    /// Last successful exchange with the coordinator.
    pub coordinator_last_contact: Option<i64>,
    /// Set while the coordinator cannot be reached.
    pub coordinator_unreachable_since: Option<i64>,
    /// Lease of the job being transferred for the coordinator.
    pub lease_expires_at: Option<i64>,
    pub network: Option<NetworkOverview>,
    pub network_at: Option<i64>,
    /// Minimum version required by the coordinator when this worker is blocked
    /// from claiming jobs until it updates.
    pub update_required_version: Option<String>,
    pub premium: Option<bool>,
    pub premium_until: Option<u64>,
    pub premium_checked_at: Option<i64>,
}

#[derive(Default)]
pub struct RuntimeStatus(Mutex<StatusSnapshot>, Mutex<NickSync>);

/// The nick this computer should show to its coordinator and the last one
/// the coordinator acknowledged, per worker id (joining another coordinator
/// sends it again).
#[derive(Default)]
struct NickSync {
    wanted: Option<String>,
    sent: Option<(String, Option<String>)>,
}

impl RuntimeStatus {
    pub fn snapshot(&self) -> StatusSnapshot {
        self.0.lock().unwrap().clone()
    }

    fn with(&self, f: impl FnOnce(&mut StatusSnapshot)) {
        f(&mut self.0.lock().unwrap());
    }

    pub fn record_error(&self, kind: ErrorKind, message: &str, retrying: bool) {
        let message = reborn_core::redact(message);
        self.with(|s| {
            s.last_error = Some(LastError {
                at: reborn_core::now_unix(),
                kind,
                message,
                retrying,
            })
        });
    }

    pub fn record_worker_error(&self, e: &WorkerError, retrying: bool) {
        self.record_error(classify(e), &e.to_string(), retrying);
    }

    pub fn clear_error(&self) {
        self.with(|s| s.last_error = None);
    }

    pub fn coordinator_ok(&self) {
        self.with(|s| {
            s.coordinator_last_contact = Some(reborn_core::now_unix());
            s.coordinator_unreachable_since = None;
        });
    }

    pub fn coordinator_failed(&self) {
        self.with(|s| {
            s.coordinator_unreachable_since
                .get_or_insert_with(reborn_core::now_unix);
        });
    }

    pub fn set_lease(&self, expires_at: Option<i64>) {
        self.with(|s| s.lease_expires_at = expires_at);
    }

    pub fn set_network(&self, n: NetworkOverview) {
        self.with(|s| {
            s.network = Some(n);
            s.network_at = Some(reborn_core::now_unix());
        });
    }

    pub fn set_update_required(&self, min_version: Option<String>) {
        self.with(|s| s.update_required_version = min_version);
    }

    /// The nick to show to the coordinator (from the current configuration).
    pub fn want_nick(&self, nick: Option<String>) {
        self.1.lock().unwrap().wanted = nick;
    }

    /// The nick to send to the coordinator as `worker_id`, unless it already
    /// has it.
    pub fn nick_to_send(&self, worker_id: &str) -> Option<Option<String>> {
        let s = self.1.lock().unwrap();
        let up_to_date = s
            .sent
            .as_ref()
            .is_some_and(|(id, n)| id == worker_id && *n == s.wanted);
        (!up_to_date).then(|| s.wanted.clone())
    }

    /// Records that the coordinator acknowledged `nick` for `worker_id`.
    pub fn nick_sent(&self, worker_id: &str, nick: Option<String>) {
        self.1.lock().unwrap().sent = Some((worker_id.to_string(), nick));
    }

    pub fn set_premium(&self, premium: bool, until: Option<u64>) {
        self.with(|s| {
            s.premium = Some(premium);
            s.premium_until = until;
            s.premium_checked_at = Some(reborn_core::now_unix());
        });
    }
}

/// Version string of this build.
pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// The newer recommended version, if this build is older.
pub fn update_available(network: Option<&NetworkOverview>) -> Option<String> {
    network
        .and_then(|n| n.latest_worker_version.clone())
        .filter(|v| reborn_protocol::is_newer_version(v, APP_VERSION))
}

/// The minimum version required by the coordinator, if this build is below it.
pub fn update_required(
    from_claim: Option<&str>,
    network: Option<&NetworkOverview>,
) -> Option<String> {
    let min = from_claim.or_else(|| network.and_then(|n| n.min_worker_version.as_deref()))?;
    if reborn_protocol::parse_version(min).is_some()
        && reborn_protocol::version_meets_minimum(APP_VERSION, min)
    {
        return None;
    }
    Some(min.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_and_redacts() {
        let e = WorkerError::Transfer(TransferError::SourceChanged(
            "size is 1, expected 42".into(),
        ));
        assert_eq!(classify(&e), ErrorKind::SourceChanged);
        let st = RuntimeStatus::default();
        st.record_worker_error(&e, true);
        let s = st.snapshot();
        assert_eq!(
            s.last_error.as_ref().unwrap().kind,
            ErrorKind::SourceChanged
        );
        assert!(s.last_error.unwrap().retrying);
        st.coordinator_failed();
        let first = st.snapshot().coordinator_unreachable_since;
        st.coordinator_failed();
        assert_eq!(
            st.snapshot().coordinator_unreachable_since,
            first,
            "keeps the first failure time"
        );
        st.coordinator_ok();
        assert!(st.snapshot().coordinator_unreachable_since.is_none());
    }

    #[test]
    fn nick_is_sent_once_per_change_and_coordinator() {
        let st = RuntimeStatus::default();
        // even "no nick" is sent once (it may clear an old one)
        assert_eq!(st.nick_to_send("w1"), Some(None));
        st.nick_sent("w1", None);
        assert_eq!(st.nick_to_send("w1"), None);
        st.want_nick(Some("zeta".into()));
        assert_eq!(st.nick_to_send("w1"), Some(Some("zeta".into())));
        st.nick_sent("w1", Some("zeta".into()));
        assert_eq!(st.nick_to_send("w1"), None);
        // another coordinator (new worker id) gets it too
        assert_eq!(st.nick_to_send("w2"), Some(Some("zeta".into())));
        // changed while a send was in flight: sent again
        st.want_nick(Some("other".into()));
        st.nick_sent("w1", Some("zeta".into()));
        assert_eq!(st.nick_to_send("w1"), Some(Some("other".into())));
    }

    #[test]
    fn update_notice_only_for_newer_versions() {
        let n = |v: &str| NetworkOverview {
            latest_worker_version: Some(v.into()),
            ..Default::default()
        };
        assert_eq!(
            update_available(Some(&n("999.0.0"))).as_deref(),
            Some("999.0.0")
        );
        assert_eq!(update_available(Some(&n(APP_VERSION))), None);
        assert_eq!(update_available(Some(&n("0.0.1"))), None);
        assert_eq!(update_available(None), None);

        let min_net = |v: &str| NetworkOverview {
            min_worker_version: Some(v.into()),
            ..Default::default()
        };
        assert_eq!(
            update_required(None, Some(&min_net("999.0.0"))).as_deref(),
            Some("999.0.0")
        );
        assert_eq!(update_required(None, Some(&min_net(APP_VERSION))), None);
        assert_eq!(update_required(None, Some(&min_net("0.0.1"))), None);
        assert_eq!(
            update_required(Some("999.0.0"), None).as_deref(),
            Some("999.0.0")
        );
    }
}
