import { Badge, Button, Card, CardTitle, Progress, Stat, formatBytes } from "@reborn/ui";
import { useTranslation } from "react-i18next";
import { ipc, type Overview } from "../lib/ipc";

export default function Home({ ov }: { ov: Overview }) {
  const { t, i18n } = useTranslation();
  const a = ov.availability;
  const when = (iso?: string) => (iso ? new Date(iso).toLocaleTimeString(i18n.language, { hour: "2-digit", minute: "2-digit" }) : "");
  const tone = a.state === "available" ? "good" : a.state === "paused" ? "neutral" : "warn";
  return (
    <div className="space-y-4">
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
    </div>
  );
}
