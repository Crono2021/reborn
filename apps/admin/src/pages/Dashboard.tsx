import { Button, Card, CardTitle, Stat, formatBytes } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type Stats } from "../lib/api";

export default function Dashboard() {
  const { t } = useTranslation();
  const [s, setS] = useState<Stats | null>(null);
  const load = () => api.stats().then(setS).catch(() => setS(null));
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
  }, []);
  if (!s) return null;
  return (
    <div className="space-y-4">
      <div className="grid grid-cols-2 gap-3 md:grid-cols-4">
        <Stat label={t("dash.workers")} value={s.workers_registered} hint={`${s.workers_connected} ${t("dash.connected")}`} />
        <Stat label={t("dash.available")} value={s.workers_available} />
        <Stat label={t("dash.resting")} value={s.workers_resting} />
        <Stat label={t("dash.pendingReview")} value={s.matches_pending_verification} />
        <Stat label={t("dash.pending")} value={s.jobs_pending} />
        <Stat label={t("dash.active")} value={s.jobs_active} />
        <Stat label={t("dash.completed")} value={s.jobs_completed} />
        <Stat label={t("dash.failed")} value={s.jobs_failed} />
        <Stat label={t("dash.reused")} value={s.jobs_reused} />
        <Stat label={t("dash.downloaded")} value={formatBytes(s.bytes_downloaded)} />
        <Stat label={t("dash.uploaded")} value={formatBytes(s.bytes_uploaded)} />
        <Stat label={t("dash.saved")} value={formatBytes(s.estimated_bytes_saved)} hint={t("dash.savedHint")} />
        <Stat label={t("dash.nzbGenerated")} value={s.nzbs_generated} />
        <Stat label={t("dash.nzbImported")} value={s.nzbs_imported} />
      </div>
      <Card>
        <CardTitle>{t("dash.queue")}</CardTitle>
        <div className="flex flex-wrap gap-2">
          <Button variant="outline" onClick={() => api.pauseQueue()}>
            {t("dash.pause")}
          </Button>
          <Button variant="outline" onClick={() => api.resumeQueue()}>
            {t("dash.resume")}
          </Button>
          <a href={api.exportUrl()} download="reborn-export.json">
            <Button variant="secondary">{t("dash.export")}</Button>
          </a>
        </div>
      </Card>
    </div>
  );
}
