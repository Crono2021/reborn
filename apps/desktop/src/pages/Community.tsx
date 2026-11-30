import { Card, CardTitle, formatBytes } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, type CommunityOverview } from "../lib/ipc";

/** The coordinator computes this at most every 15 s for everyone. */
const REFRESH_MS = 15_000;

const AVATAR = ["bg-sky-500", "bg-emerald-500", "bg-amber-500", "bg-pink-500", "bg-violet-500", "bg-orange-500"];

function avatarColor(nick: string | null): string {
  if (!nick) return "bg-slate-400 dark:bg-slate-600";
  let h = 0;
  for (const ch of nick.toLowerCase()) h = (h * 31 + ch.codePointAt(0)!) >>> 0;
  return AVATAR[h % AVATAR.length];
}

function Avatar({ nick }: { nick: string | null }) {
  const letter = nick ? [...nick][0].toUpperCase() : "?";
  return (
    <span aria-hidden="true" className={`flex size-8 shrink-0 items-center justify-center rounded-full text-sm font-bold text-white ${avatarColor(nick)}`}>
      {letter}
    </span>
  );
}

/** File types whose extension is dropped from titles ("Film.2020.mkv" → "Film.2020"). */
const MEDIA_EXT = /\.(mkv|mp4|m4v|avi|mov|wmv|webm|ts|m2ts|mpg|mpeg|iso|rar|7z|zip|par2|srt|ass|sub)$/i;

/** The title without its file extension; a name without one is kept whole. */
function displayTitle(title: string | null): string | null {
  if (!title) return null;
  return title.replace(MEDIA_EXT, "") || title;
}

export default function Community() {
  const { t, i18n } = useTranslation();
  const [c, setC] = useState<CommunityOverview | null>(null);
  useEffect(() => {
    let alive = true;
    // On an error the last figures stay on screen; nothing is shown until
    // the first answer (older coordinators answer null).
    const load = () =>
      ipc
        .community()
        .then((v) => alive && setC(v))
        .catch(() => undefined);
    load();
    const i = setInterval(load, REFRESH_MS);
    return () => {
      alive = false;
      clearInterval(i);
    };
  }, []);
  if (!c || !c.enabled) return null;

  const num = (n: number, digits = 0) => n.toLocaleString(i18n.language, { minimumFractionDigits: digits, maximumFractionDigits: digits });
  const bits = (bytesPerSec: number) => {
    const b = bytesPerSec * 8;
    return b >= 1e9 ? { v: num(b / 1e9, 2), u: "Gbps" } : { v: num(b / 1e6, 1), u: "Mbps" };
  };
  const ago = (unix: number) => {
    const s = Math.max(0, Date.now() / 1000 - unix);
    if (s < 60) return t("comm.justNow");
    if (s < 3600) return t("comm.agoMin", { n: Math.floor(s / 60) });
    if (s < 86400) return t("comm.agoH", { n: Math.floor(s / 3600) });
    return t("comm.agoD", { n: Math.floor(s / 86400) });
  };
  const nickOr = (nick: string | null, you: boolean, anon: string) => `${nick ?? anon}${you ? ` (${t("comm.you")})` : ""}`;

  const net = bits(c.upload_bytes_per_sec);
  const cat = c.catalog;
  const catTotal = cat.done + cat.active + cat.pending;
  const pct = (n: number) => (catTotal ? (100 * n) / catTotal : 0);
  const maxBytes = Math.max(1, ...c.ranking.map((r) => r.bytes_uploaded));
  const meAnonymous = c.online.some((o) => o.you && !o.nick);
  const people = c.online_count ?? c.online.length;

  return (
    <div className="space-y-4">
      <div className="rounded-xl border border-sky-200 bg-linear-to-br from-sky-50 to-white p-5 shadow-sm dark:border-sky-900 dark:from-sky-950/60 dark:to-slate-900">
        <div className="flex flex-wrap items-center gap-6">
          <div className="min-w-0 flex-1 basis-64">
            <div className="text-xs uppercase tracking-wide text-slate-500">{t("comm.now")}</div>
            <div className="mt-1 flex items-baseline gap-2">
              <span className="text-5xl font-extrabold text-slate-900 dark:text-slate-50">{net.v}</span>
              <span className="text-2xl font-bold text-emerald-600 dark:text-emerald-400">{net.u}</span>
            </div>
            <div className="mt-2 text-sm text-slate-600 dark:text-slate-300">{t("comm.people", { count: people })}</div>
          </div>
          <div className="grid flex-1 basis-72 grid-cols-2 gap-3">
            <div className="rounded-lg border border-slate-200 bg-white p-3 dark:border-slate-800 dark:bg-slate-950">
              <div className="text-2xl font-semibold">{formatBytes(c.total_bytes_uploaded)}</div>
              <div className="text-xs text-slate-500">{t("comm.totalUp")}</div>
            </div>
            <div className="rounded-lg border border-slate-200 bg-white p-3 dark:border-slate-800 dark:bg-slate-950">
              <div className="text-2xl font-semibold">{num(c.total_jobs_completed)}</div>
              <div className="text-xs text-slate-500">{t("comm.totalJobs")}</div>
            </div>
          </div>
        </div>
      </div>

      <Card>
        <div className="mb-3 flex flex-wrap items-baseline justify-between gap-2">
          <CardTitle className="mb-0">{t("comm.catalog")}</CardTitle>
          <span className="text-sm text-slate-600 dark:text-slate-300">
            {t("comm.catalogOf", { done: num(cat.done), total: num(catTotal), pct: num(pct(cat.done), 1) })}
          </span>
        </div>
        <div
          className="flex h-3 w-full overflow-hidden rounded-full bg-slate-200 dark:bg-slate-800"
          role="img"
          aria-label={`${t("comm.done")} ${num(cat.done)}, ${t("comm.active")} ${num(cat.active)}, ${t("comm.pending")} ${num(cat.pending)}`}
        >
          <div className="h-full bg-sky-600" style={{ width: `${pct(cat.done)}%` }} />
          <div className="h-full bg-emerald-500" style={{ width: `${pct(cat.active)}%` }} />
        </div>
        <div className="mt-2 flex flex-wrap gap-4 text-xs text-slate-500">
          {(
            [
              ["bg-sky-600", "comm.done", cat.done],
              ["bg-emerald-500", "comm.active", cat.active],
              ["bg-slate-300 dark:bg-slate-700", "comm.pending", cat.pending],
            ] as const
          ).map(([color, label, n]) => (
            <span key={label} className="flex items-center gap-1.5">
              <span className={`size-2.5 rounded-sm ${color}`} />
              {t(label)} {num(n)}
            </span>
          ))}
        </div>
        <h3 className="mb-1 mt-5 text-xs font-semibold uppercase tracking-wide text-slate-500">{t("comm.recent")}</h3>
        {c.recent.length === 0 ? (
          <p className="text-sm text-slate-500">{t("comm.noRecent")}</p>
        ) : (
          <ul className="divide-y divide-slate-100 dark:divide-slate-800">
            {c.recent.map((r, i) => (
              <li key={i} className="flex justify-between gap-3 py-2 text-sm">
                <span className="min-w-0 truncate" title={r.title ?? undefined}>
                  {displayTitle(r.title) ?? t("comm.noTitle")}
                </span>
                <span className="shrink-0 text-slate-500">
                  {r.nick ?? t("comm.anonymous")} · {ago(r.completed_at)}
                </span>
              </li>
            ))}
          </ul>
        )}
      </Card>

      <Card>
        <div className="mb-3 flex flex-wrap items-baseline justify-between gap-2">
          <CardTitle className="mb-0">{t("comm.online")}</CardTitle>
          <span className="text-sm text-slate-500">{t("comm.people", { count: people })}</span>
        </div>
        {c.online.length === 0 ? (
          <p className="text-sm text-slate-500">{t("comm.noOnline")}</p>
        ) : (
          <div className="overflow-x-auto">
            <table className="w-full min-w-[36rem] text-sm">
              <thead>
                <tr className="border-b border-slate-200 text-left text-xs text-slate-500 dark:border-slate-800">
                  <th className="py-2 font-medium">{t("comm.who")}</th>
                  <th className="py-2 font-medium">{t("comm.what")}</th>
                  <th className="w-40 py-2 font-medium">{t("comm.progress")}</th>
                  <th className="w-24 py-2 text-right font-medium">{t("comm.speed")}</th>
                </tr>
              </thead>
              <tbody>
                {c.online.map((o, i) => {
                  const total = o.uploads.reduce((a, u) => a + u.bytes_total, 0);
                  const done = o.uploads.reduce((a, u) => a + u.bytes_confirmed, 0);
                  const p = total ? Math.min(100, Math.round((100 * done) / total)) : 0;
                  const first = o.uploads[0];
                  return (
                    <tr key={i} className={`border-b border-slate-100 dark:border-slate-800 ${o.you ? "bg-sky-50 dark:bg-sky-900/20" : ""}`}>
                      <td className="py-2 pr-3">
                        <div className="flex items-center gap-2">
                          <Avatar nick={o.nick} />
                          <span className="truncate font-medium">{nickOr(o.nick, o.you, t("comm.anonymous"))}</span>
                        </div>
                      </td>
                      <td className="max-w-0 py-2 pr-3">
                        {first ? (
                          <span className="block truncate" title={first.title ?? undefined}>
                            {displayTitle(first.title) ?? t("comm.untitled")}
                            {o.uploads.length > 1 && <span className="text-slate-500"> {t("comm.more", { n: o.uploads.length - 1 })}</span>}
                          </span>
                        ) : (
                          <span className="text-slate-500">{t(`comm.states.${o.status}`, o.status)}</span>
                        )}
                      </td>
                      <td className="py-2 pr-3">
                        {first && (
                          <div className="flex items-center gap-2">
                            <div className="h-2 flex-1 overflow-hidden rounded-full bg-slate-200 dark:bg-slate-800">
                              <div className="h-full bg-sky-600" style={{ width: `${p}%` }} />
                            </div>
                            <span className="w-9 text-right text-xs text-slate-500">{p} %</span>
                          </div>
                        )}
                      </td>
                      <td className="py-2 text-right font-semibold text-emerald-600 dark:text-emerald-400">
                        {first ? `${bits(o.upload_bytes_per_sec).v} ${bits(o.upload_bytes_per_sec).u}` : ""}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
        {meAnonymous && <p className="mt-3 text-xs text-slate-500">{t("comm.noNick")}</p>}
      </Card>

      <Card>
        <div className="mb-3 flex flex-wrap items-baseline justify-between gap-2">
          <CardTitle className="mb-0">{t("comm.ranking")}</CardTitle>
          <span className="text-sm text-slate-500">{t("comm.rankingHelp")}</span>
        </div>
        {c.ranking.length === 0 ? (
          <p className="text-sm text-slate-500">{t("comm.noRanking")}</p>
        ) : (
          <ol className="space-y-1">
            {c.ranking.map((r, i) => {
              const gap = i > 0 && r.position > c.ranking[i - 1].position + 1;
              const medal = ["bg-amber-400 text-slate-900", "bg-slate-300 text-slate-900", "bg-orange-600 text-white"][r.position - 1];
              return (
                <li key={`${r.position}-${r.nick ?? ""}`}>
                  {gap && <div className="py-1 text-center text-slate-400" aria-hidden="true">⋯</div>}
                  <div className={`grid grid-cols-[2rem_minmax(0,1fr)_5.5rem] items-center sm:grid-cols-[2rem_minmax(0,10rem)_minmax(0,1fr)_5.5rem_6rem] gap-3 rounded-md px-2 py-1.5 text-sm ${r.you ? "bg-sky-50 dark:bg-sky-900/20" : ""}`}>
                    <span className={`flex size-7 items-center justify-center rounded-full text-xs font-bold ${medal ?? "bg-slate-100 text-slate-600 dark:bg-slate-800 dark:text-slate-300"}`}>
                      {r.position}
                    </span>
                    <span className="truncate font-medium">{nickOr(r.nick, r.you, t("comm.anonymousGroup"))}</span>
                    <div className="hidden h-2 overflow-hidden rounded-full bg-slate-200 sm:block dark:bg-slate-800">
                      <div className="h-full bg-sky-600" style={{ width: `${Math.max(2, (100 * r.bytes_uploaded) / maxBytes)}%` }} />
                    </div>
                    <span className="text-right font-semibold">{formatBytes(r.bytes_uploaded)}</span>
                    <span className="hidden text-right text-xs text-slate-500 sm:block">{t("comm.jobs", { count: r.jobs_completed })}</span>
                  </div>
                </li>
              );
            })}
          </ol>
        )}
      </Card>
    </div>
  );
}
