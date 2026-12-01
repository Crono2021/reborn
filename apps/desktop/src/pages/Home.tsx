import { Badge, Button, Card, CardTitle, Progress, Stat, formatBytes } from "@reborn/ui";
import { openUrl } from "@tauri-apps/plugin-opener";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, type Overview } from "../lib/ipc";
import Community from "./Community";

/** Bytes/second from successive totals (smoothed over the last samples). */
function useSpeed(down: number, up: number) {
  const samples = useRef<{ t: number; d: number; u: number }[]>([]);
  const [speed, setSpeed] = useState({ d: 0, u: 0 });
  useEffect(() => {
    const now = Date.now();
    const s = samples.current;
    s.push({ t: now, d: down, u: up });
    while (s.length > 1 && now - s[0].t > 6000) s.shift();
    if (s.length >= 2) {
      const a = s[0];
      const dt = (now - a.t) / 1000;
      if (dt > 0) setSpeed({ d: Math.max(0, (down - a.d) / dt), u: Math.max(0, (up - a.u) / dt) });
    }
  }, [down, up]);
  return speed;
}

/** Only this URL prefix may be opened (see src-tauri/capabilities). */
const RELEASES_URL = "https://github.com/sl13-dev/reborn/releases";

const Mbps = (bps: number) => `${((bps * 8) / 1e6).toFixed(1)} Mbps`;

function QuotaRow({ label, used, limit, fmt }: { label: string; used: number; limit: number | null; fmt: (n: number) => string }) {
  const { t } = useTranslation();
  return (
    <div>
      <div className="flex justify-between text-sm">
        <span>{label}</span>
        <span className="text-slate-500">
          {fmt(used)} / {limit ? fmt(limit) : t("home.noLimit")}
        </span>
      </div>
      {limit ? <Progress className="mt-1" value={Math.min(100, (100 * used) / limit)} /> : null}
    </div>
  );
}

export default function Home({ ov }: { ov: Overview }) {
  const { t, i18n } = useTranslation();
  const a = ov.availability;
  const st = ov.status;
  const net = st.network;
  const speed = useSpeed(ov.bytes_down_total, ov.bytes_up_total);
  const time = (unix: number) => new Date(unix * 1000).toLocaleTimeString(i18n.language, { hour: "2-digit", minute: "2-digit" });
  const when = (iso?: string) => (iso ? new Date(iso).toLocaleTimeString(i18n.language, { hour: "2-digit", minute: "2-digit" }) : "");
  const tone = a.state === "available" ? "good" : a.state === "paused" ? "neutral" : "warn";
  const premiumDays = st.premium_until ? Math.floor((st.premium_until * 1000 - Date.now()) / 86_400_000) : null;
  return (
    <div className="space-y-4">
      {ov.update_available && (
        <div className="rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm text-amber-900 dark:border-amber-700 dark:bg-amber-950 dark:text-amber-200">
          {t("home.update", { v: ov.update_available, cur: ov.app_version })}{" "}
          <button
            className="font-medium underline"
            onClick={() => openUrl(`${RELEASES_URL}/tag/v${encodeURIComponent(ov.update_available!)}`).catch(() => openUrl(RELEASES_URL))}
          >
            {t("home.releases")}
          </button>
        </div>
      )}
      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <Stat label={t("home.alldebrid")} value={<Badge tone={ov.alldebrid_configured ? "good" : "bad"}>{ov.alldebrid_configured ? t("home.ok") : t("home.missing")}</Badge>} />
        <Stat label={t("home.usenet")} value={<Badge tone={ov.usenet_configured ? "good" : "bad"}>{ov.usenet_configured ? t("home.ok") : t("home.missing")}</Badge>} />
        <Stat
          label={t("home.coordinator")}
          value={<Badge tone={ov.coordinator_enabled ? (ov.worker_running ? "info" : "neutral") : "neutral"}>{ov.coordinator_enabled ? t("home.on") : t("home.off")}</Badge>}
          hint={ov.coordinator_url ?? undefined}
        />
        <Stat label={t("home.worker")} value={<Badge tone={tone}>{t(`home.states.${a.state}`, a.state)}</Badge>} hint={a.until ? t("home.nextBreak", { t: when(a.until) }) : undefined} />
      </div>

      <div className="grid grid-cols-2 gap-3 lg:grid-cols-4">
        <Stat label={`${t("home.speed")} ↓`} value={<span className="text-xl font-semibold">{formatBytes(speed.d)}/s</span>} hint={Mbps(speed.d)} />
        <Stat label={`${t("home.speed")} ↑`} value={<span className="text-xl font-semibold">{formatBytes(speed.u)}/s</span>} hint={Mbps(speed.u)} />
        <Stat label={t("home.conns")} value={<span className="text-xl font-semibold">{ov.connections_open}</span>} hint={t("home.connsHint", { max: ov.connections_max })} />
        <Stat
          label={t("home.premium")}
          value={
            st.premium == null ? (
              <span className="text-sm text-slate-500">{t("home.unknown")}</span>
            ) : st.premium ? (
              <Badge tone={premiumDays !== null && premiumDays < 7 ? "warn" : "good"}>{premiumDays !== null ? t("home.premiumDays", { n: premiumDays }) : t("home.ok")}</Badge>
            ) : (
              <Badge tone="bad">{t("home.notPremium")}</Badge>
            )
          }
          hint={st.premium_until ? t("home.premiumUntil", { d: new Date(st.premium_until * 1000).toLocaleDateString(i18n.language) }) : undefined}
        />
      </div>

      {st.last_error && (
        <Card>
          <CardTitle>{t("home.lastError")}</CardTitle>
          <p className="text-sm">{t(`home.errors.${st.last_error.kind}`)}</p>
          <p className="mt-1 text-xs text-slate-500">
            {t("home.at", { t: time(st.last_error.at) })}
            {st.last_error.retrying ? ` · ${t("home.retrying")}` : ""}
          </p>
          <p className="mt-1 break-all font-mono text-xs text-slate-500">{st.last_error.message}</p>
        </Card>
      )}

      {ov.coordinator_enabled && (
        <Card>
          <CardTitle>{t("home.network")}</CardTitle>
          {net ? (
            <div className="grid grid-cols-2 gap-3 text-sm lg:grid-cols-4">
              <div>
                <div className="text-2xl font-semibold">{net.jobs_pending}</div>
                <div className="text-slate-500">{t("home.queue")}</div>
              </div>
              <div>
                <div className="text-2xl font-semibold">{net.jobs_active}</div>
                <div className="text-slate-500">{t("home.inProgress")}</div>
              </div>
              <div>
                <div className="text-2xl font-semibold">{net.workers_active}</div>
                <div className="text-slate-500">{t("home.collaborators")}</div>
              </div>
              <div>
                <div className="text-2xl font-semibold">{formatBytes(net.bytes_published_today)}</div>
                <div className="text-slate-500">
                  {t("home.netToday")} · {t("home.netFiles", { n: net.files_published_today })}
                </div>
              </div>
            </div>
          ) : (
            <p className="text-sm text-slate-500">{t("home.never")}</p>
          )}
          <div className="mt-3 text-xs text-slate-500">
            {t("home.coordStatus")}:{" "}
            {st.coordinator_unreachable_since ? (
              <span className="text-red-600">{t("home.unreachable", { t: time(st.coordinator_unreachable_since) })}</span>
            ) : st.coordinator_last_contact ? (
              t("home.lastContact", { t: time(st.coordinator_last_contact) })
            ) : (
              t("home.never")
            )}
            {st.lease_expires_at ? ` · ${t("home.lease", { t: time(st.lease_expires_at) })}` : ""}
          </div>
        </Card>
      )}

      <Card>
        <CardTitle>{t("home.today")}</CardTitle>
        <div className="grid grid-cols-2 gap-3 text-sm">
          <div>
            <div className="text-2xl font-semibold">{formatBytes(ov.usage.downloaded_today)}</div>
            <div className="text-slate-500">{t("home.down")}</div>
          </div>
          <div>
            <div className="text-2xl font-semibold">{formatBytes(ov.usage.uploaded_today)}</div>
            <div className="text-slate-500">{t("home.up")}</div>
          </div>
        </div>
        <div className="mt-4 space-y-3">
          <div className="text-sm font-medium">{t("home.quota")}</div>
          <QuotaRow label={t("home.quotaDown")} used={ov.usage.downloaded_today} limit={ov.quota.daily_download_limit} fmt={formatBytes} />
          <QuotaRow label={t("home.quotaUp")} used={ov.usage.uploaded_today} limit={ov.quota.daily_upload_limit} fmt={formatBytes} />
          <QuotaRow
            label={t("home.quotaTime")}
            used={Math.round(ov.usage.active_secs_today / 60)}
            limit={ov.quota.max_active_minutes_per_day}
            fmt={(n) => t("home.minutes", { n })}
          />
        </div>
        {ov.worker_job && ov.worker_job.total_bytes > 0 && (
          <div className="mt-4">
            <Progress value={(100 * ov.worker_job.bytes_confirmed) / ov.worker_job.total_bytes} />
          </div>
        )}
        <div className="mt-4">
          {ov.usage.manual_pause ? (
            <Button onClick={() => ipc.setManualPause(false)}>{t("home.resume")}</Button>
          ) : (
            <Button variant="outline" onClick={() => ipc.setManualPause(true)}>
              {t("home.pause")}
            </Button>
          )}
        </div>
      </Card>

      {ov.coordinator_enabled && <Community />}
    </div>
  );
}
