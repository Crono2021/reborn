import { Badge, Button, Card, CardTitle, Input, Label, Progress, Textarea, formatBytes } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, importInChunks, type BulkAction, type ImportReport, type Job, type JobFilter, type Kind } from "../lib/api";
import { ago, stateTone } from "../lib/format";
import { IMPORT_FORMAT, KindTabs, MetaCell, type KindTab } from "../components/Media";

const STATES = ["", "pending", "assigned", "running", "retrying", "completed", "failed", "cancelled", "reused"];
const PAGE_SIZES = [50, 100, 200, 500];

export default function Jobs() {
  const { t, i18n } = useTranslation();
  const [jobs, setJobs] = useState<Job[]>([]);
  const [state, setState] = useState("");
  const [search, setSearch] = useState("");
  const [text, setText] = useState("");
  const [importKind, setImportKind] = useState<Kind>("movie");
  const [tab, setTab] = useState<KindTab>("movie");
  const [report, setReport] = useState<ImportReport | null>(null);
  // A chosen file is imported straight from disk (any size), not via the text box.
  const [file, setFile] = useState<File | null>(null);
  const [fileKey, setFileKey] = useState(0);
  const [progress, setProgress] = useState<[number, number] | null>(null);
  const clearFile = () => {
    setFile(null);
    setFileKey((k) => k + 1);
  };
  const [error, setError] = useState<string | null>(null);
  const [total, setTotal] = useState(0);
  const [page, setPage] = useState(0);
  const [pageSize, setPageSize] = useState(100);
  // Selected ids on this page, or every job matching the filter.
  const [selected, setSelected] = useState<Set<string>>(new Set());
  const [allMatching, setAllMatching] = useState(false);
  const [bulkMsg, setBulkMsg] = useState<string | null>(null);
  const filter: JobFilter = { state: state || undefined, search: search || undefined, kind: tab || undefined };
  const pages = Math.max(1, Math.ceil(total / pageSize));
  const load = () =>
    api.jobs(filter, pageSize, page * pageSize).then((r) => {
      setJobs(r.jobs);
      setTotal(r.total);
    });
  // A new filter starts at the first page with nothing selected.
  useEffect(() => {
    setPage(0);
    setSelected(new Set());
    setAllMatching(false);
  }, [state, search, tab, pageSize]);
  useEffect(() => {
    load();
    const i = setInterval(load, 10000);
    return () => clearInterval(i);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [state, search, tab, page, pageSize]);
  const pageIds = jobs.map((j) => j.id);
  const pageAllSelected = pageIds.length > 0 && pageIds.every((id) => selected.has(id));
  const count = allMatching ? total : selected.size;
  const toggle = (id: string) => {
    setAllMatching(false);
    const n = new Set(selected);
    if (n.has(id)) n.delete(id);
    else n.add(id);
    setSelected(n);
  };
  const runBulk = async (action: BulkAction) => {
    let priority: number | undefined;
    if (action === "priority") {
      const v = prompt(t("jobs.bulk.priorityPrompt"));
      if (v === null || !/^-?\d+$/.test(v.trim())) return;
      priority = Number(v.trim());
    }
    if (action === "delete" && !confirm(t("jobs.bulk.deleteConfirm", { count }))) return;
    await act(async () => {
      const r = await api.bulk(action, allMatching ? { all: true, filter } : { ids: [...selected] }, priority);
      setBulkMsg(t("jobs.bulk.result", r));
      setSelected(new Set());
      setAllMatching(false);
    });
  };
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
        <Textarea value={text} onChange={(e) => setText(e.target.value)} placeholder={fmt.example} disabled={!!file || !!progress} />
        <div className="mt-3 flex flex-wrap items-end gap-3">
          <div>
            <Label>{t("jobs.file")}</Label>
            <input
              key={fileKey}
              type="file"
              accept=".txt,.csv,text/plain,text/csv"
              className="text-sm"
              disabled={!!progress}
              onChange={(e) => {
                setReport(null);
                setFile(e.target.files?.[0] ?? null);
              }}
            />
            {file && (
              <span className="ml-2 text-sm text-slate-500">
                {formatBytes(file.size)}{" "}
                <button type="button" className="underline" onClick={clearFile} disabled={!!progress}>
                  {t("jobs.removeFile")}
                </button>
              </span>
            )}
          </div>
          <Button
            disabled={(!file && !text.trim()) || !!progress}
            onClick={() =>
              act(async () => {
                try {
                  const source = file ? await file.text() : text;
                  const r = await importInChunks(source, importKind, (d, n) => setProgress([d, n]));
                  setReport(r);
                  if (r.invalid === 0) {
                    setText("");
                    clearFile();
                  }
                } finally {
                  setProgress(null);
                }
              })
            }
          >
            {t("jobs.add")}
          </Button>
          {progress && progress[1] > 1 && (
            <span className="text-sm text-slate-500">{t("jobs.importing", { done: progress[0], total: progress[1] })}</span>
          )}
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
        {count > 0 && (
          <div className="flex flex-wrap items-center gap-2 border-y border-slate-200 bg-slate-50 px-4 py-2 text-sm dark:border-slate-800 dark:bg-slate-900/60">
            <span className="font-medium">{t("jobs.bulk.selected", { count })}</span>
            {pageAllSelected && !allMatching && total > pageIds.length && (
              <button type="button" className="text-sky-700 underline dark:text-sky-400" onClick={() => setAllMatching(true)}>
                {t("jobs.bulk.selectAll", { count: total })}
              </button>
            )}
            <span className="ml-auto flex flex-wrap gap-1">
              <Button size="sm" variant="outline" onClick={() => runBulk("cancel")}>
                {t("jobs.cancel")}
              </Button>
              <Button size="sm" variant="outline" onClick={() => runBulk("retry")}>
                {t("jobs.retry")}
              </Button>
              <Button size="sm" variant="outline" onClick={() => runBulk("priority")}>
                {t("jobs.priority")}
              </Button>
              <Button size="sm" variant="ghost" className="text-red-600" onClick={() => runBulk("delete")}>
                {t("jobs.delete")}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  setSelected(new Set());
                  setAllMatching(false);
                }}
              >
                {t("jobs.bulk.clear")}
              </Button>
            </span>
          </div>
        )}
        {bulkMsg && <p className="px-4 pt-2 text-sm text-slate-600 dark:text-slate-400">{bulkMsg}</p>}
        <div className="overflow-x-auto">
          <table className="w-full text-sm">
            <thead className="text-left text-xs uppercase text-slate-500">
              <tr>
                <th className="w-8 p-3">
                  <input
                    type="checkbox"
                    aria-label={t("jobs.bulk.selectPage")}
                    checked={pageAllSelected}
                    onChange={() => {
                      setAllMatching(false);
                      const n = new Set(selected);
                      pageIds.forEach((id) => (pageAllSelected ? n.delete(id) : n.add(id)));
                      setSelected(n);
                    }}
                  />
                </th>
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
                  <td className="p-3">
                    <input type="checkbox" aria-label={j.link} checked={allMatching || selected.has(j.id)} onChange={() => toggle(j.id)} />
                  </td>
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
                    {j.repeated && ["pending", "retrying"].includes(j.state) && (
                      <Badge tone="warn" className="ml-1" title={t("jobs.repeatedHint")}>
                        {t("jobs.repeated")}
                      </Badge>
                    )}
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
          <div className="flex flex-wrap items-center gap-2 border-t border-slate-100 p-3 text-sm dark:border-slate-800">
            <span className="text-slate-500">
              {t("jobs.page.range", { from: total === 0 ? 0 : page * pageSize + 1, to: Math.min(total, (page + 1) * pageSize), total })}
            </span>
            <span className="ml-auto flex items-center gap-1">
              <select
                className="h-8 rounded-md border border-slate-300 bg-transparent px-2 text-sm dark:border-slate-700"
                aria-label={t("jobs.page.size")}
                value={pageSize}
                onChange={(e) => setPageSize(Number(e.target.value))}
              >
                {PAGE_SIZES.map((n) => (
                  <option key={n} value={n}>
                    {t("jobs.page.perPage", { n })}
                  </option>
                ))}
              </select>
              <Button size="sm" variant="outline" disabled={page === 0} onClick={() => setPage(0)}>
                «
              </Button>
              <Button size="sm" variant="outline" disabled={page === 0} onClick={() => setPage(page - 1)}>
                ‹
              </Button>
              <span className="px-2">{t("jobs.page.of", { page: page + 1, pages })}</span>
              <Button size="sm" variant="outline" disabled={page + 1 >= pages} onClick={() => setPage(page + 1)}>
                ›
              </Button>
              <Button size="sm" variant="outline" disabled={page + 1 >= pages} onClick={() => setPage(pages - 1)}>
                »
              </Button>
            </span>
          </div>
        </div>
      </Card>
    </div>
  );
}
