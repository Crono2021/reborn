import { Badge, Button, Card, CardTitle, Input, Label, Progress, Textarea } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type ImportReport, type Job, type Kind } from "../lib/api";
import { ago, stateTone } from "../lib/format";
import { IMPORT_FORMAT, KindTabs, MetaCell, type KindTab } from "../components/Media";

const STATES = ["", "pending", "running", "retrying", "completed", "failed", "cancelled", "reused"];

export default function Jobs() {
  const { t, i18n } = useTranslation();
  const [jobs, setJobs] = useState<Job[]>([]);
  const [state, setState] = useState("");
  const [search, setSearch] = useState("");
  const [text, setText] = useState("");
  const [importKind, setImportKind] = useState<Kind>("movie");
  const [tab, setTab] = useState<KindTab>("movie");
  const [report, setReport] = useState<ImportReport | null>(null);
  const [error, setError] = useState<string | null>(null);
  const load = () => api.jobs(state || undefined, search || undefined, tab || undefined).then((r) => setJobs(r.jobs));
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state, search, tab]);
  const act = async (f: () => Promise<unknown>) => {
    try {
      setError(null);
      await f();
      await load();
    } catch (e) {
      setError(String((e as Error).message));
    }
  };
  const fmt = IMPORT_FORMAT[importKind];
  return (
    <div className="space-y-4">
      <Card>
        <CardTitle>{t("jobs.import")}</CardTitle>
        <div className="mb-3 inline-flex rounded-md border border-slate-300 p-0.5 dark:border-slate-700" role="radiogroup">
          {(["movie", "series"] as const).map((k) => (
            <button
              key={k}
              type="button"
              role="radio"
              aria-checked={importKind === k}
              onClick={() => {
                setImportKind(k);
                setReport(null);
              }}
              className={
                importKind === k
                  ? "rounded bg-sky-600 px-3 py-1 text-sm font-medium text-white"
                  : "rounded px-3 py-1 text-sm text-slate-600 hover:text-slate-900 dark:text-slate-400 dark:hover:text-slate-100"
              }
            >
              {t(k === "movie" ? "media.movies" : "media.series")}
            </button>
          ))}
        </div>
        <p className="text-sm text-slate-500">{t("jobs.importHelp")}</p>
        <pre className="my-2 overflow-x-auto rounded-md bg-slate-100 p-2 text-xs dark:bg-slate-900">
          {fmt.header}
          {"\n"}
          {fmt.example}
        </pre>
        <Textarea value={text} onChange={(e) => setText(e.target.value)} placeholder={fmt.example} />
        <div className="mt-3 flex flex-wrap items-end gap-3">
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
          <Button
            disabled={!text.trim()}
            onClick={() =>
              act(async () => {
                const r = await api.importLinks(text, importKind);
                setReport(r);
                if (r.invalid === 0) setText("");
              })
            }
          >
            {t("jobs.add")}
          </Button>
        </div>
        {report && (
          <div className="mt-2 text-sm">
            <p>{t("jobs.result", { ...report })}</p>
            {report.rejected && report.rejected.length > 0 && (
              <ul className="mt-1 list-disc pl-5 text-red-600">
                {report.rejected.map((r) => (
                  <li key={r.line}>{t("jobs.rejectedLine", { line: r.line, problem: t(`jobs.problem.${r.problem}`) })}</li>
                ))}
              </ul>
            )}
          </div>
        )}
      </Card>
      <Card className="p-0">
        <KindTabs value={tab} onChange={setTab} />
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
                    <MetaCell
                      m={j}
                      fallbackKind={tab || "movie"}
                      save={async (m) => {
                        await api.setJobMeta(j.id, m);
                        await load();
                      }}
                    />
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
                    {!["assigned", "running"].includes(j.state) && (
                      <Button
                        size="sm"
                        variant="ghost"
                        className="text-red-600"
                        onClick={() => confirm(t("jobs.deleteConfirm")) && act(() => api.deleteJob(j.id))}
                      >
                        {t("jobs.delete")}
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
