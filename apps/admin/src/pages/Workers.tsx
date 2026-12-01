import { Badge, Button, Card, CardTitle, Input, Label, formatBytes } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type Worker } from "../lib/api";
import { ago, stateTone } from "../lib/format";

export default function Workers() {
  const { t, i18n } = useTranslation();
  const [workers, setWorkers] = useState<Worker[]>([]);
  const [label, setLabel] = useState("");
  const [hours, setHours] = useState(24);
  const [token, setToken] = useState<string | null>(null);
  const load = () => api.workers().then((r) => setWorkers(r.workers));
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
  }, []);
  return (
    <div className="space-y-4">
      <Card>
        <CardTitle>{t("workers.enroll")}</CardTitle>
        <div className="flex flex-wrap items-end gap-3">
          <div className="min-w-48 flex-1">
            <Label>{t("workers.label")}</Label>
            <Input value={label} maxLength={100} onChange={(e) => setLabel(e.target.value)} />
          </div>
          <div>
            <Label>{t("workers.hours")}</Label>
            <Input type="number" className="w-24" min={1} max={720} value={hours} onChange={(e) => setHours(Number(e.target.value))} />
          </div>
          <Button disabled={!label.trim()} onClick={async () => setToken((await api.enroll(label, hours)).enrollment_token)}>
            {t("workers.create")}
          </Button>
        </div>
        {token && (
          <div className="mt-3 rounded-md bg-amber-50 p-3 text-sm dark:bg-amber-900/30">
            <code className="block break-all font-mono">{token}</code>
            <p className="mt-2 text-xs">{t("workers.tokenOnce", { hours })}</p>
          </div>
        )}
      </Card>
      <Card className="overflow-x-auto p-0">
        <table className="w-full text-sm">
          <thead className="text-left text-xs uppercase text-slate-500">
            <tr>
              <th className="p-3">{t("workers.name")}</th>
              <th className="p-3">{t("workers.status")}</th>
              <th className="p-3">{t("workers.lastSeen")}</th>
              <th className="p-3">{t("workers.done")}</th>
              <th className="p-3">↓ / ↑</th>
              <th className="p-3" />
            </tr>
          </thead>
          <tbody>
            {workers.map((w) => (
              <tr key={w.id} className="border-t border-slate-100 dark:border-slate-800">
                <td className="p-3">
                  <div>{w.name}</div>
                  {w.nick && <div className="text-xs text-sky-700 dark:text-sky-400">{t("workers.nick", { nick: w.nick })}</div>}
                  <div className="text-xs text-slate-500">
                    {w.platform} · v{w.app_version}
                  </div>
                </td>
                <td className="p-3">
                  {w.revoked ? <Badge tone="bad">{t("workers.revoked")}</Badge> : <Badge tone={stateTone(w.status)}>{t(`states.${w.status}`, w.status)}</Badge>}
                  {w.status_detail && <div className="mt-1 text-xs text-slate-500">{w.status_detail}</div>}
                </td>
                <td className="p-3">{ago(w.last_seen, i18n.language)}</td>
                <td className="p-3">
                  {w.jobs_completed} / {w.jobs_failed}✗
                </td>
                <td className="whitespace-nowrap p-3">
                  {formatBytes(w.bytes_downloaded)} / {formatBytes(w.bytes_uploaded)}
                </td>
                <td className="p-3">
                  {!w.revoked && (
                    <Button
                      size="sm"
                      variant="destructive"
                      onClick={async () => {
                        if (confirm(t("workers.confirmRevoke"))) {
                          await api.revoke(w.id);
                          load();
                        }
                      }}
                    >
                      {t("workers.revoke")}
                    </Button>
                  )}
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {workers.length === 0 && <p className="p-4 text-sm text-slate-500">{t("workers.empty")}</p>}
      </Card>
    </div>
  );
}
