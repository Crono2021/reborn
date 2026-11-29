import { Badge, Button, Card, CardTitle, Input, Progress, formatBytes } from "@reborn/ui";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, type TransferView } from "../lib/ipc";

function eta(sec: number) {
  if (!Number.isFinite(sec) || sec <= 0) return "—";
  const h = Math.floor(sec / 3600);
  const m = Math.floor((sec % 3600) / 60);
  return h ? `${h} h ${m} min` : `${Math.max(1, m)} min`;
}

export default function Transfers() {
  const { t } = useTranslation();
  const [list, setList] = useState<TransferView[]>([]);
  const [link, setLink] = useState("");
  const [random, setRandom] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const prev = useRef<Record<string, { d: number; u: number; c: number; at: number }>>({});
  const [speeds, setSpeeds] = useState<Record<string, { d: number; u: number; c: number }>>({});
  useEffect(() => {
    const load = async () => {
      const l = await ipc.listTransfers();
      const now = Date.now();
      const sp: Record<string, { d: number; u: number; c: number }> = {};
      for (const x of l) {
        const p = prev.current[x.id];
        if (p) {
          const dt = (now - p.at) / 1000;
          sp[x.id] = { d: (x.progress.bytes_downloaded - p.d) / dt, u: (x.progress.bytes_uploaded - p.u) / dt, c: (x.progress.bytes_confirmed - p.c) / dt };
        }
        prev.current[x.id] = { d: x.progress.bytes_downloaded, u: x.progress.bytes_uploaded, c: x.progress.bytes_confirmed, at: now };
      }
      setSpeeds(sp);
      setList(l);
    };
    load();
    const i = setInterval(load, 1500);
    return () => clearInterval(i);
  }, []);
  return (
    <div className="space-y-4">
      <Card>
        <CardTitle>{t("tr.new")}</CardTitle>
        <form
          className="flex flex-col gap-2 sm:flex-row"
          onSubmit={async (e) => {
            e.preventDefault();
            setError(null);
            try {
              await ipc.startTransfer(link.trim(), random);
              setLink("");
            } catch (err) {
              setError(String(err));
            }
          }}
        >
          <Input placeholder={t("tr.link")} value={link} onChange={(e) => setLink(e.target.value)} />
          <Button disabled={!link.trim()}>{t("tr.start")}</Button>
        </form>
        <label className="mt-2 flex items-center gap-2 text-sm">
          <input type="checkbox" checked={random} onChange={(e) => setRandom(e.target.checked)} /> {t("tr.random")}
        </label>
        <p className="mt-2 text-xs text-slate-500">{t("tr.legal")}</p>
        {error && <p className="mt-2 text-sm text-red-600">{error}</p>}
      </Card>
      {list.length === 0 && <p className="text-sm text-slate-500">{t("tr.empty")}</p>}
      {list.map((x) => {
        const p = x.progress;
        const pct = p.total_bytes ? (100 * p.bytes_confirmed) / p.total_bytes : 0;
        const s = speeds[x.id];
        const name = x.files.map((f) => f[0]).join(", ") || x.link;
        const tone = x.state === "completed" ? "good" : x.state === "failed" ? "bad" : x.state === "running" ? "info" : "warn";
        return (
          <Card key={x.id}>
            <div className="flex flex-wrap items-center gap-2">
              <div className="min-w-0 flex-1 truncate font-medium" title={name}>
                {name}
              </div>
              <Badge tone={tone}>{t(`tr.states.${x.state}`)}</Badge>
            </div>
            <div className="mt-1 text-xs text-slate-500">
              {formatBytes(p.bytes_confirmed)} / {formatBytes(p.total_bytes)} · {t("tr.segments", { a: p.segments_confirmed, b: p.total_segments })}
              {p.post_retries > 0 && ` · ${t("tr.retries", { n: p.post_retries })}`}
            </div>
            <Progress className="mt-2" value={pct} />
            {x.state === "running" && s && (
              <div className="mt-2 text-xs text-slate-500">
                ↓ {formatBytes(Math.max(0, s.d))}/s · ↑ {formatBytes(Math.max(0, s.u))}/s · {t("tr.eta", { t: eta((p.total_bytes - p.bytes_confirmed) / s.c) })}
              </div>
            )}
            {x.error && <p className="mt-2 text-sm text-red-600">{x.error}</p>}
            {x.warnings?.includes("random_names_same_type") && <p className="mt-2 text-sm text-amber-700">{t("tr.collision")}</p>}
            {x.nzb_path && <p className="mt-2 truncate font-mono text-xs text-slate-500">{x.nzb_path}</p>}
            <div className="mt-3 flex gap-2">
              {x.state === "running" && (
                <Button size="sm" variant="outline" onClick={() => ipc.control(x.id, "pause")}>
                  {t("tr.pause")}
                </Button>
              )}
              {x.state === "paused" && (
                <Button size="sm" onClick={() => ipc.control(x.id, "resume")}>
                  {t("tr.resume")}
                </Button>
              )}
              {(x.state === "running" || x.state === "paused" || x.state === "queued") && (
                <Button size="sm" variant="ghost" onClick={() => ipc.control(x.id, "cancel")}>
                  {t("tr.cancel")}
                </Button>
              )}
              {(x.state === "failed" || x.state === "cancelled") && (
                <Button size="sm" variant="outline" onClick={() => ipc.startTransfer(x.link)}>
                  ↻
                </Button>
              )}
            </div>
          </Card>
        );
      })}
    </div>
  );
}
