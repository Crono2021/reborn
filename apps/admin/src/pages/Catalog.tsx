import { Badge, Button, Card, Input, formatBytes } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type CatalogRow } from "../lib/api";
import { stateTone } from "../lib/format";
import { KindTabs, MetaCell, type KindTab } from "../components/Media";
import ExternalNzbQueue from "../components/ExternalNzbQueue";

export default function Catalog() {
  const { t } = useTranslation();
  const [rows, setRows] = useState<CatalogRow[]>([]);
  const [search, setSearch] = useState("");
  const [conf, setConf] = useState("");
  const [msg, setMsg] = useState<string | null>(null);
  const [tab, setTab] = useState<KindTab>("movie");
  const load = () => api.catalog(search || undefined, conf || undefined, tab || undefined).then((r) => setRows(r.files));
  useEffect(() => {
    load();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [search, conf, tab]);
  return (
    <>
    <Card className="p-0">
      <KindTabs value={tab} onChange={setTab} />
      <div className="flex flex-wrap items-center gap-2 p-4">
        <Input className="max-w-sm" placeholder={t("catalog.search")} value={search} onChange={(e) => setSearch(e.target.value)} />
        <select className="h-9 rounded-md border border-slate-300 bg-transparent px-2 text-sm dark:border-slate-700" value={conf} onChange={(e) => setConf(e.target.value)}>
          <option value="">{t("catalog.confidence")}</option>
          {["confirmed", "probable", "unverified"].map((c) => (
            <option key={c} value={c}>
              {t(`states.${c}`)}
            </option>
          ))}
        </select>
        <label className="ml-auto cursor-pointer text-sm text-sky-700 underline dark:text-sky-400">
          {t("catalog.importNzb")}
          <input
            type="file"
            accept=".nzb,application/x-nzb"
            className="hidden"
            onChange={async (e) => {
              const f = e.target.files?.[0];
              if (!f) return;
              try {
                await api.importNzb(await f.text());
                load();
              } catch (err) {
                setMsg(String((err as Error).message));
              }
            }}
          />
        </label>
      </div>
      {msg && <p className="px-4 text-sm text-red-600">{msg}</p>}
      <div className="overflow-x-auto">
        <table className="w-full text-sm">
          <thead className="text-left text-xs uppercase text-slate-500">
            <tr>
              <th className="p-3">{t("catalog.name")}</th>
              <th className="p-3">{t("catalog.size")}</th>
              <th className="p-3">{t("catalog.confidence")}</th>
              <th className="p-3">{t("catalog.origin")}</th>
              <th className="p-3" />
            </tr>
          </thead>
          <tbody>
            {rows.map((r) => (
              <tr key={r.id} className="border-t border-slate-100 dark:border-slate-800">
                <td className="max-w-xs p-3">
                  <div className="truncate">{r.original_name}</div>
                  {r.sha256 && <div className="truncate font-mono text-xs text-slate-500">{r.sha256}</div>}
                  <MetaCell
                    m={r}
                    fallbackKind={tab || "movie"}
                    save={async (m) => {
                      await api.setCatalogMeta(r.id, m);
                      await load();
                    }}
                  />
                </td>
                <td className="whitespace-nowrap p-3">{formatBytes(r.size)}</td>
                <td className="p-3">
                  <Badge tone={stateTone(r.confidence)}>{t(`states.${r.confidence}`)}</Badge>
                </td>
                <td className="p-3">{t(`states.${r.provenance}`, r.provenance)}</td>
                <td className="space-x-1 whitespace-nowrap p-3">
                  <a href={api.nzbUrl(r.nzb_id)}>
                    <Button size="sm" variant="secondary">
                      {t("catalog.download")}
                    </Button>
                  </a>
                  {r.confidence !== "confirmed" && (
                    <>
                      <Button
                        size="sm"
                        variant="outline"
                        onClick={async () => {
                          const sha = prompt(t("catalog.shaPrompt"))?.trim();
                          if (sha) {
                            try {
                              await api.review(r.id, true, sha);
                              load();
                            } catch (err) {
                              setMsg(String((err as Error).message));
                            }
                          }
                        }}
                      >
                        {t("catalog.confirm")}
                      </Button>
                      {r.confidence === "probable" && (
                        <Button size="sm" variant="ghost" onClick={async () => (await api.review(r.id, false), load())}>
                          {t("catalog.reject")}
                        </Button>
                      )}
                    </>
                  )}
                  <Button
                    size="sm"
                    variant="ghost"
                    className="text-red-600"
                    onClick={async () => {
                      if (!confirm(t("catalog.deleteConfirm", { name: r.original_name }))) return;
                      try {
                        await api.deleteCatalog(r.id);
                        load();
                      } catch (err) {
                        setMsg(String((err as Error).message));
                      }
                    }}
                  >
                    {t("catalog.delete")}
                  </Button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
        {rows.length === 0 && <p className="p-4 text-sm text-slate-500">{t("catalog.empty")}</p>}
      </div>
    </Card>
      <ExternalNzbQueue />
    </>
  );
}
