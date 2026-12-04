import { CloudUpload, Download, Hourglass, CircleCheck, Users } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { Tab } from "../App";
import { MetaChips } from "../components/Media";
import { QueueToggle } from "../components/QueueToggle";
import { Button, Card, EmptyState, Kpi, LinkButton, Poster, Progress, SectionTitle, Status, formatBytes, formatSpeed } from "../components/ui";
import { api, type Home } from "../lib/api";
import { ago, catalogTitle, jobTitle } from "../lib/format";

function formatCheckMs(ms: number | null | undefined): string {
  if (ms == null || !Number.isFinite(ms)) return "—";
  if (ms < 1000) return `${Math.round(ms)} ms`;
  return `${(ms / 1000).toFixed(ms >= 10_000 ? 0 : 1)} s`;
}

export default function Dashboard({ go }: { go: (t: Tab) => void }) {
  const { t, i18n } = useTranslation();
  const [h, setH] = useState<Home | null>(null);
  const load = () => api.home().then(setH).catch(() => setH(null));
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
  }, []);
  if (!h) return null;
  const s = h.stats;
  return (
    <div className="space-y-6">
      <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
        <Kpi icon={Hourglass} tone="warn" label={t("home.queued")} value={s.jobs_pending.toLocaleString(i18n.language)} hint={t("home.queuedHint", { failed: s.jobs_failed })} />
        <Kpi icon={CloudUpload} tone="info" label={t("home.uploading")} value={s.jobs_active} hint={t("home.uploadingHint", { speed: formatSpeed(h.upload_bps) })} />
        <Kpi icon={CircleCheck} tone="good" label={t("home.today")} value={h.published_today} hint={t("home.todayHint", { total: s.files_processed })} />
        <Kpi icon={Users} tone="accent" label={t("home.people")} value={s.workers_connected} hint={t("home.peopleHint", { total: s.workers_registered })} />
      </div>

      <div className="grid gap-6 xl:grid-cols-[minmax(0,1fr)_20rem]">
        <div className="space-y-6">
          <Card>
            <SectionTitle
              action={
                <Button variant="ghost" size="sm" onClick={() => go("jobs")}>
                  {t("home.seeAll")}
                </Button>
              }
            >
              {t("home.nowTitle")}
            </SectionTitle>
            {h.active.length === 0 ? (
              <EmptyState icon={CloudUpload} title={t("home.nowEmpty")} />
            ) : (
              <ul className="divide-y divide-line">
                {h.active.map((j) => {
                  const pct = j.bytes_total > 0 ? (100 * j.bytes_confirmed) / j.bytes_total : 0;
                  return (
                    <li key={j.id} className="flex items-center gap-3 py-3">
                      <Poster src={j.tmdb?.poster} title={jobTitle(j).title} kind={j.kind} className="w-10" />
                      <div className="min-w-0 flex-1">
                        <div className="flex items-baseline gap-2">
                          <span className="truncate font-medium">{jobTitle(j).title}</span>
                          {j.tmdb?.year && <span className="text-sm text-muted">{j.tmdb.year}</span>}
                        </div>
                        <MetaChips m={j} className="mt-1" />
                        <Progress value={pct} className="mt-2" />
                      </div>
                      <span className="w-20 text-right text-sm tabular-nums text-muted">{j.bytes_total > 0 ? `${Math.round(pct)} %` : "—"}</span>
                    </li>
                  );
                })}
              </ul>
            )}
          </Card>

          <Card>
            <SectionTitle
              action={
                <Button variant="ghost" size="sm" onClick={() => go("catalog")}>
                  {t("home.seeAll")}
                </Button>
              }
            >
              {t("home.recentTitle")}
            </SectionTitle>
            {h.recent.length === 0 ? (
              <EmptyState title={t("home.recentEmpty")} />
            ) : (
              <div className="grid grid-cols-3 gap-3 sm:grid-cols-4 md:grid-cols-6">
                {h.recent.map((r) => (
                  <div key={r.id} className="min-w-0">
                    <Poster src={r.tmdb?.poster} title={catalogTitle(r)} kind={r.kind} className="w-full" />
                    <div className="mt-1.5 truncate text-sm font-medium" title={catalogTitle(r)}>
                      {catalogTitle(r)}
                    </div>
                    <div className="truncate text-xs text-muted">
                      {r.tmdb?.episode_name ?? (r.tmdb?.year ? String(r.tmdb.year) : "")} {r.tmdb?.episode_name || r.tmdb?.year ? "·" : ""} {ago(r.published_at, i18n.language)}
                    </div>
                  </div>
                ))}
              </div>
            )}
          </Card>
        </div>

        <div className="space-y-6">
          <Card>
            <SectionTitle hint={t("home.queueHint")}>{t("home.queue")}</SectionTitle>
            <div className="flex flex-wrap items-center gap-2">
              <Status tone={s.queue_paused ? "warn" : "good"} pulse={!s.queue_paused}>
                {s.queue_paused ? t("queue.paused") : t("queue.running")}
              </Status>
              <QueueToggle paused={s.queue_paused} onChange={(paused) => setH({ ...h, stats: { ...s, queue_paused: paused } })} />
            </div>
          </Card>
          {h.replica && (
            <Card>
              <SectionTitle
                action={
                  h.replica.accounts_configured === 0 ? (
                    <Button variant="ghost" size="sm" onClick={() => go("settings")}>
                      {t("home.replicaConfigure")}
                    </Button>
                  ) : (
                    <Status tone="good">{h.replica.accounts_configured}</Status>
                  )
                }
              >
                {t("home.replicaTitle")}
              </SectionTitle>
              {h.replica.accounts_configured === 0 ? (
                <p className="text-sm text-muted">{t("home.replicaOff")}</p>
              ) : (
                <dl className="space-y-2 text-sm">
                  {[
                    [t("home.replicaVerified"), h.replica.verified.toLocaleString(i18n.language), "text-good"],
                    [t("home.replicaPending"), h.replica.pending.toLocaleString(i18n.language), "text-info"],
                    [t("home.replicaIncomplete"), h.replica.incomplete.toLocaleString(i18n.language), "text-warn"],
                    ...(h.replica.corrupt > 0
                      ? [[t("home.replicaCorrupt"), h.replica.corrupt.toLocaleString(i18n.language), "text-bad"]]
                      : []),
                    [t("home.replicaUnavailable"), h.replica.unavailable.toLocaleString(i18n.language), "text-bad"],
                    [t("home.replicaAvgTime"), formatCheckMs(h.replica.avg_check_ms), ""],
                  ].map(([k, v, cls]) => (
                    <div key={k} className="flex justify-between gap-2">
                      <dt className="text-muted">{k}</dt>
                      <dd className={`font-medium tabular-nums ${cls}`}>{v}</dd>
                    </div>
                  ))}
                </dl>
              )}
            </Card>
          )}
          <Card>
            <SectionTitle>{t("home.totals")}</SectionTitle>
            <dl className="space-y-2 text-sm">
              {[
                [t("dash.completed"), s.jobs_completed.toLocaleString(i18n.language)],
                [t("home.reused"), s.jobs_reused.toLocaleString(i18n.language)],
                [t("home.uploaded"), formatBytes(s.bytes_uploaded)],
                [t("home.downloaded"), formatBytes(s.bytes_downloaded)],
                [t("dash.nzbGenerated"), s.nzbs_generated.toLocaleString(i18n.language)],
                [t("home.review"), s.matches_pending_verification.toLocaleString(i18n.language)],
              ].map(([k, v]) => (
                <div key={k} className="flex justify-between gap-2">
                  <dt className="text-muted">{k}</dt>
                  <dd className="font-medium tabular-nums">{v}</dd>
                </div>
              ))}
            </dl>
            <LinkButton href={api.exportUrl()} download="reborn-export.json" className="mt-4" variant="outline">
              <Download size={14} /> {t("dash.export")}
            </LinkButton>
          </Card>
        </div>
      </div>
    </div>
  );
}
