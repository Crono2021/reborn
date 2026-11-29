import { Badge, Button, Card, CardTitle, Input, Label, Progress, Textarea } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type ImportReport, type Job } from "../lib/api";
import { ago, stateTone } from "../lib/format";

const STATES = ["", "pending", "running", "retrying", "completed", "failed", "cancelled", "reused"];

export default function Jobs() {
  const { t, i18n } = useTranslation();
  const [jobs, setJobs] = useState<Job[]>([]);
  const [state, setState] = useState("");
  const [search, setSearch] = useState("");
  const [text, setText] = useState("");
  const [prio, setPrio] = useState(0);
  const [report, setReport] = useState<ImportReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = () => api.jobs(state || undefined, search || undefined).then((r) => setJobs(r.jobs));
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state, search]);
  const act = async (f: () => Promise<unknown>) => {
    try {
      setError(null);
      await f();
      await load();
    } catch (e) {
      setError(String((e as Error).message));
    }
  };
  return (
    <div className="space-y-4">
      <Card>
        <CardTitle>{t("jobs.import")}</CardTitle>
        <p className="mb-2 text-sm text-slate-500">{t("jobs.importHelp")}</p>
        <Textarea value={text} onChange={(e) => setText(e.target.value)} placeholder="https://…" />
        <div className="mt-3 flex flex-wrap items-end gap-3">
          <div>
            <Label>{t("jobs.priority")}</Label>
            <Input type="number" className="w-24" value={prio} onChange={(e) => setPrio(Number(e.target.value))} />
          </div>
          <div>
            <Label>{t("jobs.file")}</Label>
            <input
              type="file"
              accept=".txt,.csv,text/plain,text/csv"
              className="text-sm"
              onChange={async (e) => {
                const f = e.target.files?.[0];
                if (f && f.size < 16 * 1024 * 1024) setText(await f.text());
              }}
            />
          </div>
          <Button disabled={!text.trim()} onClick={() => act(async () => setReport(await api.importLinks(text, prio)))}>
            {t("jobs.add")}
          </Button>
        </div>
        {report && <p className="mt-2 text-sm">{t("jobs.result", { ...report })}</p>}
      </Card>
      <Card className="p-0">
        <div className="flex flex-wrap gap-2 p-4">
          <select className="h-9 rounded-md border border-slate-300 bg-transparent px-2 text-sm dark:border-slate-700" value={state} onChange={(e) => setState(e.target.value)}>
            {STATES.map((s) => (
              <option key={s} value={s}>
                {s ? t(`states.${s}`) : t("jobs.all")}
              </option>
            ))}
          </select>
          <Input className="max-w-xs" placeholder={t("jobs.filter")} value={search} onChange={(e) => setSearch(e.target.value)} />
        </div>
        {error && <p className="px-4 text-sm text-red-600">{error}</p>}
        <div className="overflow-x-auto">
          <table className="w-full text-sm">
            <thead className="text-left text-xs uppercase text-slate-500">
              <tr>
                <th className="p-3">{t("jobs.link")}</th>
                <th className="p-3">{t("jobs.state")}</th>
                <th className="p-3">{t("jobs.progress")}</th>
                <th className="p-3">{t("jobs.attempts")}</th>
                <th className="p-3">{t("jobs.actions")}</th>
              </tr>
            </thead>
            <tbody>
              {jobs.map((j) => (
                <tr key={j.id} className="border-t border-slate-100 align-top dark:border-slate-800">
                  <td className="max-w-xs p-3">
                    <div className="truncate font-mono text-xs" title={j.link}>
                      {j.link}
                    </div>
                    <div className="text-xs text-slate-500">
                      {ago(j.updated_at, i18n.language)} · P{j.priority}
                    </div>
                    {j.last_error && <div className="mt-1 text-xs text-red-600">{j.last_error}</div>}
                  </td>
                  <td className="p-3">
                    <Badge tone={stateTone(j.state)}>{t(`states.${j.state}`, j.state)}</Badge>
                  </td>
                  <td className="w-40 p-3">{j.bytes_total > 0 && <Progress value={(100 * j.bytes_confirmed) / j.bytes_total} />}</td>
                  <td className="p-3">
                    {j.attempts}/{j.max_attempts}
                  </td>
                  <td className="space-x-1 whitespace-nowrap p-3">
                    {!["completed", "cancelled", "reused", "failed"].includes(j.state) && (
                      <Button size="sm" variant="outline" onClick={() => act(() => api.cancel(j.id))}>
                        {t("jobs.cancel")}
                      </Button>
                    )}
                    {["failed", "cancelled"].includes(j.state) && (
                      <Button size="sm" variant="outline" onClick={() => act(() => api.retry(j.id))}>
                        {t("jobs.retry")}
                      </Button>
                    )}
                    {j.nzb_id && (
                      <a href={api.nzbUrl(j.nzb_id)}>
                        <Button size="sm" variant="secondary">
                          {t("jobs.nzb")}
                        </Button>
                      </a>
                    )}
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
          {jobs.length === 0 && <p className="p-4 text-sm text-slate-500">{t("jobs.empty")}</p>}
        </div>
      </Card>
    </div>
  );
}
