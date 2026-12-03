import { CloudUpload, Monitor, Users } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import EnrollCard from "../components/EnrollCard";
import { Button, Card, Chip, EmptyState, Poster, Progress, Status, cn, formatBytes, formatSpeed } from "../components/ui";
import { api, type Worker } from "../lib/api";
import { ago, episodeCode, stateTone } from "../lib/format";

const AVATAR_TONES = ["bg-accent-soft text-accent", "bg-good-soft text-good", "bg-warn-soft text-warn", "bg-info-soft text-info", "bg-bad-soft text-bad"];

function avatarTone(s: string): string {
  let h = 0;
  for (const c of s) h = (h * 31 + c.charCodeAt(0)) >>> 0;
  return AVATAR_TONES[h % AVATAR_TONES.length]!;
}

function Person({ w, reload }: { w: Worker; reload: () => void }) {
  const { t, i18n } = useTranslation();
  const who = w.nick ?? w.name;
  const cur = w.current;
  const pct = cur && cur.bytes_total > 0 ? (100 * cur.bytes_confirmed) / cur.bytes_total : 0;
  const curTitle = cur ? (cur.tmdb?.title ?? cur.title ?? (cur.tmdb_id ? `TMDB ${cur.tmdb_id}` : "…")) : "";
  const online = !w.revoked && w.status !== "disconnected";
  return (
    <Card className={cn("flex flex-col gap-4 p-4 sm:flex-row sm:items-center", !online && "opacity-70")}>
      <div className="flex min-w-0 items-center gap-3 sm:w-52">
        <div className={cn("relative flex size-11 shrink-0 items-center justify-center rounded-full text-lg font-semibold", avatarTone(who))}>
          {who.slice(0, 1).toUpperCase()}
          <span className={cn("absolute right-0 bottom-0 size-3 rounded-full border-2 border-surface", online ? "bg-good" : "bg-muted")} />
        </div>
        <div className="min-w-0">
          <div className="truncate font-semibold">{who}</div>
          <div className="flex items-center gap-1 truncate text-xs text-muted">
            <Monitor size={12} /> {w.nick ? `${w.name} · ` : ""}
            {w.platform} · v{w.app_version}
          </div>
          <div className="mt-1">
            {w.revoked ? (
              <Status tone="bad">{t("workers.revoked")}</Status>
            ) : (
              <Status tone={stateTone(w.status)} pulse={w.status === "transferring"} title={w.status_detail ?? undefined}>
                {t(`states.${w.status}`, w.status)}
              </Status>
            )}
          </div>
        </div>
      </div>

      <div className="min-w-0 flex-1">
        {cur ? (
          <div className="flex items-center gap-3">
            <Poster src={cur.tmdb?.poster} title={curTitle} kind={cur.kind} className="w-10" />
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-1 text-xs text-muted">
                <CloudUpload size={12} /> {t("workers.uploadingNow")}
                {episodeCode(cur) && <Chip tone="accent">{episodeCode(cur)}</Chip>}
              </div>
              <div className="truncate text-sm font-medium" title={curTitle}>
                {curTitle}
              </div>
              <div className="mt-1.5 flex items-center gap-2">
                <Progress value={pct} />
                <span className="w-10 whitespace-nowrap text-right text-xs tabular-nums text-muted">{Math.round(pct)} %</span>
              </div>
            </div>
          </div>
        ) : (
          <p className="text-sm text-muted">{online ? t("workers.idle") : t("workers.seen", { when: ago(w.last_seen, i18n.language) })}</p>
        )}
      </div>

      <div className="flex items-center gap-3 sm:w-48 sm:justify-end">
        <div className="text-right">
          <div className="text-lg font-semibold tabular-nums">{formatSpeed(cur?.upload_bps)}</div>
          <div className="text-xs text-muted">{t("workers.totals", { done: w.jobs_completed, failed: w.jobs_failed, up: formatBytes(w.bytes_uploaded) })}</div>
        </div>
        {!w.revoked && (
          <Button
            size="sm"
            variant="danger"
            onClick={async () => {
              if (confirm(t("workers.confirmRevoke"))) {
                await api.revoke(w.id);
                reload();
              }
            }}
          >
            {t("workers.revoke")}
          </Button>
        )}
      </div>
    </Card>
  );
}

export default function Workers() {
  const { t } = useTranslation();
  const [workers, setWorkers] = useState<Worker[] | null>(null);
  const [inviting, setInviting] = useState(false);
  const load = () => api.workers().then((r) => setWorkers(r.workers));
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
  }, []);
  // Online first, then the most recently seen.
  const sorted = [...(workers ?? [])].sort((a, b) => {
    const on = (w: Worker) => (!w.revoked && w.status !== "disconnected" ? 1 : 0);
    return on(b) - on(a) || (b.current ? 1 : 0) - (a.current ? 1 : 0) || b.last_seen - a.last_seen;
  });
  return (
    <div className="space-y-4">
      <div className="flex">
        <Button className="ml-auto" variant={inviting ? "secondary" : "primary"} onClick={() => setInviting(!inviting)}>
          {t("workers.invite")}
        </Button>
      </div>
      {inviting && <EnrollCard title={t("workers.invite")} />}
      {workers && workers.length === 0 ? (
        <Card>
          <EmptyState icon={Users} title={t("workers.empty")} />
        </Card>
      ) : (
        <div className="space-y-2">
          {sorted.map((w) => (
            <Person key={w.id} w={w} reload={load} />
          ))}
        </div>
      )}
    </div>
  );
}
