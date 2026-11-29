import { Badge, Button, Card, CardTitle, Input, formatBytes } from "@reborn/ui";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type SearchResult } from "../lib/api";
import { stateTone } from "../lib/format";

export default function SearchPage() {
  const { t } = useTranslation();
  const [q, setQ] = useState("");
  const [res, setRes] = useState<SearchResult | null>(null);
  const [msg, setMsg] = useState<string | null>(null);
  return (
    <div className="space-y-4">
      <Card>
        <form
          className="flex gap-2"
          onSubmit={async (e) => {
            e.preventDefault();
            setMsg(null);
            setRes(await api.search(q));
          }}
        >
          <Input value={q} onChange={(e) => setQ(e.target.value)} placeholder={t("search.placeholder")} maxLength={200} />
          <Button disabled={!q.trim()}>{t("search.go")}</Button>
        </form>
        <p className="mt-2 text-xs text-slate-500">{t("search.warning")}</p>
      </Card>
      {msg && <p className="text-sm text-emerald-700">{msg}</p>}
      {res && (
        <>
          <Card>
            <CardTitle>{t("search.internal")}</CardTitle>
            {res.internal.map((r) => (
              <div key={r.id} className="flex items-center gap-2 border-t border-slate-100 py-2 text-sm dark:border-slate-800">
                <span className="truncate">{r.original_name}</span>
                <span className="text-slate-500">{formatBytes(r.size)}</span>
                <Badge tone={stateTone(r.confidence)} className="ml-auto">
                  {t(`states.${r.confidence}`)}
                </Badge>
              </div>
            ))}
          </Card>
          <Card>
            <CardTitle>{t("search.external")}</CardTitle>
            {res.indexers_configured === 0 && <p className="text-sm text-slate-500">{t("search.noIndexers")}</p>}
            {res.errors.map((e) => (
              <p key={e} className="text-sm text-red-600">
                {e}
              </p>
            ))}
            {res.external.map((c) => (
              <div key={c.indexer + c.guid} className="flex flex-wrap items-center gap-2 border-t border-slate-100 py-2 text-sm dark:border-slate-800">
                <span className="truncate">{c.title}</span>
                <span className="text-slate-500">
                  {formatBytes(c.size ?? undefined)} · {c.indexer}
                </span>
                <Badge tone="neutral">{t("states.unverified")}</Badge>
                <Button
                  size="sm"
                  variant="outline"
                  className="ml-auto"
                  onClick={async () => {
                    await api.importCandidate(c.indexer, c.guid);
                    setMsg(t("search.imported"));
                  }}
                >
                  {t("search.import")}
                </Button>
              </div>
            ))}
          </Card>
        </>
      )}
    </div>
  );
}
