// The one screen: what the app is doing, one main button, and the network.
import { AlertTriangle, ArrowDown, ArrowDownUp, ArrowUp, ChevronLeft, ChevronRight, Flag, Moon, Pause, Play, Plug, Radio, RotateCw, Search, Server, Settings2, ShieldCheck, Trophy, Users } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, Card, Logo, Notice, ProgressBar } from "../components/ui";
import { explainStatus, type FixTarget } from "../lib/errors";
import { formatBytes, formatSpeed, ipc, isWeb, openExternal, type CommunityOverview, type Overview } from "../lib/ipc";

type State = "uploading" | "waiting" | "paused" | "resting" | "capped" | "stopped" | "problem";

/** Upload/download speed from the totals of consecutive polls (smoothed). */
function useSpeeds(ov: Overview) {
  const last = useRef<{ t: number; up: number; down: number } | null>(null);
  const [speed, setSpeed] = useState({ up: 0, down: 0 });
  useEffect(() => {
    const now = performance.now();
    const prev = last.current;
    last.current = { t: now, up: ov.bytes_up_total, down: ov.bytes_down_total };
    if (!prev) return;
    const dt = (now - prev.t) / 1000;
    if (dt <= 0.2) return;
    const up = Math.max(0, (ov.bytes_up_total - prev.up) / dt);
    const down = Math.max(0, (ov.bytes_down_total - prev.down) / dt);
    setSpeed((s) => ({ up: s.up * 0.4 + up * 0.6, down: s.down * 0.4 + down * 0.6 }));
  }, [ov.bytes_up_total, ov.bytes_down_total]);
  return speed;
}

function stateOf(ov: Overview, up: number): State {
  if (ov.worker_error && !ov.worker_running) return "problem";
  if (ov.usage.manual_pause) return "paused";
  if (!ov.worker_running) return "stopped";
  if (ov.availability.state === "upload_cap_reached") return "capped";
  if (ov.availability.state !== "available") return "resting";
  if (ov.worker_job && (ov.connections_open > 0 || up > 0)) return "uploading";
  return "waiting";
}

const stateStyle: Record<State, { icon: typeof Radio; ring: string; dot: string }> = {
  uploading: { icon: ArrowUp, ring: "from-violet-500 to-indigo-500", dot: "bg-emerald-500" },
  waiting: { icon: Search, ring: "from-sky-400 to-violet-500", dot: "bg-sky-500" },
  paused: { icon: Pause, ring: "from-slate-400 to-slate-500", dot: "bg-slate-400" },
  resting: { icon: Moon, ring: "from-indigo-400 to-slate-500", dot: "bg-indigo-400" },
  capped: { icon: Flag, ring: "from-emerald-400 to-teal-500", dot: "bg-emerald-500" },
  stopped: { icon: Plug, ring: "from-slate-400 to-slate-500", dot: "bg-slate-400" },
  problem: { icon: AlertTriangle, ring: "from-amber-400 to-red-500", dot: "bg-red-500" },
};

/** "at 09:00" today, "on Monday at 09:00" another day. */
function useWhen() {
  const { t, i18n } = useTranslation();
  return (iso: string | null | undefined) => {
    if (!iso) return "";
    const d = new Date(iso);
    const time = d.toLocaleTimeString(i18n.language, { hour: "2-digit", minute: "2-digit" });
    if (d.toDateString() === new Date().toDateString()) return t("dash.at", { time });
    return t("dash.onAt", { day: d.toLocaleDateString(i18n.language, { weekday: "long" }), time });
  };
}

/** Why the worker is not working now, when the schedule or a limit stops it. */
function useWhy(ov: Overview) {
  const { t } = useTranslation();
  const when = useWhen();
  const a = ov.availability;
  switch (a.state) {
    case "resting": return t("dash.why.resting", { t: when(a.until) });
    case "outside_schedule": return a.next_start ? t("dash.why.outside_schedule", { t: when(a.next_start) }) : t("dash.why.outside_never");
    case "quota_reached": return t("dash.why.quota_reached", { t: when(a.resets_at) });
    case "upload_cap_reached": return t("dash.why.upload_cap_reached", { size: formatBytes(a.limit) });
    default: return null;
  }
}

export default function Dashboard({ ov, onSettings }: { ov: Overview; onSettings: (focus?: FixTarget) => void }) {
  const { t } = useTranslation();
  const speed = useSpeeds(ov);
  const state = stateOf(ov, speed.up);
  const [busy, setBusy] = useState(false);
  const [updating, setUpdating] = useState(false);
  const style = stateStyle[state];
  const Icon = style.icon;
  const why = useWhy(ov);

  async function primary() {
    setBusy(true);
    try {
      if (state === "capped") {
        await ipc.resetUploadCap();
      } else if (state === "paused") {
        await ipc.setManualPause(false);
        if (!ov.worker_running) await ipc.workerStart();
      } else if (state === "stopped" || state === "problem") {
        await ipc.workerStart();
      } else {
        await ipc.setManualPause(true);
      }
    } finally {
      setBusy(false);
    }
  }
  const primaryLabel = state === "capped" ? t("dash.resetCap") : state === "paused" ? t("dash.resume") : state === "stopped" ? t("dash.start") : state === "problem" ? t("dash.retry") : t("dash.pause");
  const primaryIcon = state === "paused" || state === "stopped" || state === "capped" ? <Play size={16} /> : state === "problem" ? <RotateCw size={16} /> : <Pause size={16} />;

  const job = ov.worker_job;
  const jobFraction = job && job.total_bytes > 0 ? job.bytes_confirmed / job.total_bytes : 0;
  const problem = ov.worker_error
    ? { ...explainStatus("other", ov.worker_error), raw: ov.worker_error, retrying: false }
    : ov.status.last_error && Date.now() / 1000 - ov.status.last_error.at < 30 * 60
      ? { ...explainStatus(ov.status.last_error.kind, ov.status.last_error.message), raw: ov.status.last_error.message, retrying: ov.status.last_error.retrying }
      : null;

  return (
    <div className="mx-auto flex min-h-screen w-full max-w-3xl flex-col gap-4 px-4 py-5 sm:px-6">
      <header className="flex items-center justify-between">
        <Logo />
        <Button variant="ghost" onClick={() => onSettings()} icon={<Settings2 size={17} />} className="h-9 px-3">
          <span className="hidden sm:inline">{t("dash.settings")}</span>
        </Button>
      </header>

      {ov.update_required_version && (
        <Notice
          tone="warn"
          action={
            ov.update_status?.can_self_update ? (
              <Button
                variant="primary"
                loading={updating || ov.update_status.state === "downloading" || ov.update_status.state === "restarting"}
                className="h-8 shrink-0 px-3 text-xs"
                onClick={async () => {
                  setUpdating(true);
                  try {
                    await ipc.updateApply();
                  } catch {
                    await ipc.updateCheck().catch(() => {});
                  } finally {
                    setUpdating(false);
                  }
                }}
              >
                {t("dash.updateNow")}
              </Button>
            ) : (
              <Button
                variant="secondary"
                className="h-8 shrink-0 px-3 text-xs"
                onClick={() => void openExternal(ov.update_status?.release_url ?? "https://github.com/sl13-dev/reborn/releases/latest")}
              >
                {t("dash.download")}
              </Button>
            )
          }
        >
          <div>
            {t(ov.update_status?.can_self_update ? "dash.updateRequired" : "dash.updateRequiredManual", {
              v: ov.update_required_version.replace(/^v/, ""),
            })}
            {!ov.update_status?.can_self_update && ov.update_status?.cannot_update_reason && (
              <span className="mt-1 block text-xs opacity-80">{ov.update_status.cannot_update_reason}</span>
            )}
          </div>
        </Notice>
      )}

      {!ov.update_required_version && ov.update_available && !isWeb() && (
        <Notice
          tone="info"
          action={
            ov.update_status?.can_self_update &&
            (ov.update_status.state === "available" || ov.update_status.state === "ready_to_restart") ? (
              <Button
                variant="secondary"
                loading={updating}
                className="h-8 shrink-0 px-3 text-xs"
                onClick={async () => {
                  setUpdating(true);
                  try {
                    await ipc.updateApply();
                  } catch {
                    await ipc.updateCheck().catch(() => {});
                  } finally {
                    setUpdating(false);
                  }
                }}
              >
                {t("dash.updateNow")}
              </Button>
            ) : (
              <Button variant="secondary" className="h-8 shrink-0 px-3 text-xs" onClick={() => void openExternal("https://github.com/sl13-dev/reborn/releases/latest")}>
                {t("dash.download")}
              </Button>
            )
          }
        >
          {t("dash.update", { v: ov.update_available })}
        </Notice>
      )}

      <Card className="overflow-hidden p-0">
        <div className="flex flex-col gap-5 p-6 sm:flex-row sm:items-center">
          <div className={`relative flex h-16 w-16 shrink-0 items-center justify-center rounded-2xl bg-gradient-to-br ${style.ring} text-white shadow-lg`}>
            <Icon size={28} strokeWidth={2.2} />
            <span className={`absolute -right-1 -top-1 h-3.5 w-3.5 rounded-full border-2 border-card ${style.dot} ${state === "uploading" || state === "waiting" ? "pulse-dot" : ""}`} />
          </div>
          <div className="min-w-0 flex-1">
            <h1 className="text-2xl font-semibold tracking-tight">
              {state === "resting" && (ov.availability.state === "outside_schedule" || ov.availability.state === "quota_reached") ? t(`dash.title.${ov.availability.state}`) : t(`dash.states.${state}`)}
            </h1>
            <p className="mt-0.5 text-sm text-muted">{(state === "resting" || state === "capped") && why ? why : t(`dash.stateText.${state}`)}</p>
          </div>
          <Button onClick={primary} loading={busy} icon={primaryIcon} variant={state === "uploading" || state === "waiting" || state === "resting" ? "secondary" : "primary"} className="h-11 min-w-32 px-5">
            {primaryLabel}
          </Button>
        </div>

        {job && job.total_bytes > 0 && (
          <div className="border-t border-line bg-field/50 px-6 py-4">
            <div className="mb-2 flex items-baseline justify-between gap-3 text-sm">
              <span className="min-w-0 truncate">
                <span className="text-muted">{t("dash.current")} · </span>
                <span className="font-medium">{ov.current_file ?? "…"}</span>
              </span>
              <span className="shrink-0 tabular-nums text-muted">{Math.floor(jobFraction * 100)}%</span>
            </div>
            <ProgressBar value={jobFraction} />
            <p className="mt-1.5 text-xs tabular-nums text-muted">{t("dash.of", { done: formatBytes(job.bytes_confirmed), total: formatBytes(job.total_bytes) })}</p>
          </div>
        )}
      </Card>

      {problem && (
        <Notice
          tone={problem.retrying ? "warn" : "bad"}
          action={
            problem.fix && (
              <Button variant="secondary" className="h-8 shrink-0 px-3 text-xs" onClick={() => onSettings(problem.fix)}>
                {t(`dash.fix.${problem.fix}`)}
              </Button>
            )
          }
        >
          <p className="font-medium">{t(`err.${problem.key}`)}</p>
          {problem.retrying && <p className="mt-0.5 opacity-80">{t("dash.retrying")}</p>}
          <details className="mt-1.5">
            <summary className="cursor-pointer text-xs opacity-70">{t("dash.details")}</summary>
            <p className="mt-1 break-words font-mono text-[11px] opacity-70">{problem.raw}</p>
          </details>
        </Notice>
      )}

      <div className="grid grid-cols-2 gap-3 sm:grid-cols-4">
        <Stat icon={<ArrowUp size={15} />} label={t("dash.up")} value={formatSpeed(speed.up)} accent />
        <Stat icon={<ArrowDown size={15} />} label={t("dash.down")} value={formatSpeed(speed.down)} />
        <Stat icon={<Radio size={15} />} label={t("dash.today")} value={formatBytes(ov.usage.uploaded_today)} />
        <Stat icon={<Plug size={15} />} label={t("dash.conns")} value={`${ov.connections_open}`} sub={t("dash.connsOf", { max: ov.connections_max })} />
      </div>

      <CheckerStatus ov={ov} onSettings={() => onSettings("checker")} />

      <Accounts ov={ov} onSettings={() => onSettings("destination")} />

      <Community />
    </div>
  );
}

function Stat({ icon, label, value, sub, accent }: { icon: React.ReactNode; label: string; value: string; sub?: string; accent?: boolean }) {
  return (
    <div className="rounded-2xl border border-line bg-card px-4 py-3.5 shadow-card">
      <div className={`flex items-center gap-1.5 text-xs font-medium ${accent ? "text-violet-600 dark:text-violet-400" : "text-muted"}`}>
        {icon}
        {label}
      </div>
      <div className="mt-1 text-xl font-semibold tabular-nums tracking-tight">
        {value}
        {sub && <span className="ml-1 text-xs font-normal text-muted">{sub}</span>}
      </div>
    </div>
  );
}

const roleIcon = { download: ArrowDown, upload: ArrowUp, both: ArrowDownUp };

/** Whether links are being checked with the dedicated download account:
 *  green when it is set up, red when it is missing or has no password. */
function CheckerStatus({ ov, onSettings }: { ov: Overview; onSettings: () => void }) {
  const { t } = useTranslation();
  const account = (ov.usenet_accounts ?? []).find((a) => a.role === "checker");
  const on = !!account?.ready;
  const hint = on ? t("checker.onHint", { host: account.host || account.name }) : account ? t("checker.notReady") : t("checker.offHint");
  return (
    <button
      type="button"
      onClick={onSettings}
      title={hint}
      data-checker={on ? "on" : "off"}
      className={
        "flex w-full items-center gap-2.5 rounded-2xl border px-4 py-3 text-left text-sm shadow-card transition-colors " +
        (on
          ? "border-emerald-200 bg-emerald-50 text-emerald-900 hover:bg-emerald-100 dark:border-emerald-900/50 dark:bg-emerald-950/40 dark:text-emerald-200"
          : "border-red-200 bg-red-50 text-red-900 hover:bg-red-100 dark:border-red-900/50 dark:bg-red-950/40 dark:text-red-200")
      }
    >
      <span aria-hidden className={"size-2.5 shrink-0 rounded-full " + (on ? "bg-emerald-500" : "bg-red-500")} />
      <ShieldCheck size={16} className="shrink-0" />
      <span className="font-medium">{t(on ? "checker.on" : "checker.off")}</span>
      <span className="min-w-0 truncate text-xs opacity-80">{hint}</span>
    </button>
  );
}

/** Usenet accounts in use. Hidden with a single account. */
function Accounts({ ov, onSettings }: { ov: Overview; onSettings: () => void }) {
  const { t } = useTranslation();
  const list = (ov.usenet_accounts ?? []).filter(
    (a): a is typeof a & { role: keyof typeof roleIcon } => a.role != null && a.role !== "checker",
  );
  if (list.length < 2) return null;
  return (
    <div className="rounded-2xl border border-line bg-card px-4 py-3.5 shadow-card">
      <div className="flex items-center justify-between gap-2">
        <button type="button" onClick={onSettings} className="flex items-center gap-1.5 text-xs font-medium text-muted hover:text-ink">
          <Server size={15} />
          {t("accounts.dashTitle")}
        </button>
      </div>
      <ul className="mt-2 flex flex-wrap gap-2">
        {list.map((a) => {
          const Icon = roleIcon[a.role];
          return (
            <li key={a.name} title={t(`accounts.roleHint.${a.role}`)} className="flex min-w-0 items-center gap-1.5 rounded-lg border border-line bg-field/40 px-2.5 py-1 text-xs">
              <Icon size={12} className="shrink-0 text-violet-600 dark:text-violet-400" />
              <span className="truncate font-medium">{a.host || a.name}</span>
              <span className="text-muted">{t(`accounts.roles.${a.role}`)} · {a.connections}</span>
              {!a.ready && <span className="text-amber-600 dark:text-amber-400">· {t("accounts.notReady")}</span>}
            </li>
          );
        })}
      </ul>
    </div>
  );
}

function Community() {
  const { t, i18n } = useTranslation();
  const [c, setC] = useState<CommunityOverview | null>(null);
  const [open, setOpen] = useState(false);
  const [page, setPage] = useState(0);
  useEffect(() => {
    let alive = true;
    const load = () => ipc.community().then((v) => alive && setC(v)).catch(() => {});
    load();
    const i = setInterval(load, 15000);
    return () => {
      alive = false;
      clearInterval(i);
    };
  }, []);
  if (!c?.enabled) return null;
  const me = c.ranking.find((r) => r.you);
  const online = c.online_count ?? c.online.length;
  // The coordinator sends the top positions in order and, when you are lower
  // down, your own row last: page through the former and pin the latter.
  const top = c.ranking.filter((r, i) => r.position === i + 1);
  const pinned = me && !top.includes(me) ? me : null;
  const pages = Math.max(1, Math.ceil(top.length / RANK_PAGE));
  const current = Math.min(page, pages - 1);
  const rows = top.slice(current * RANK_PAGE, (current + 1) * RANK_PAGE);
  const myPage = me && !pinned ? Math.floor((me.position - 1) / RANK_PAGE) : null;
  return (
    <Card className="p-0">
      <div className="flex flex-wrap items-center gap-x-6 gap-y-3 p-5">
        <div className="flex items-center gap-3">
          <span className="flex h-10 w-10 items-center justify-center rounded-xl bg-violet-100 text-violet-700 dark:bg-violet-500/15 dark:text-violet-300">
            <Users size={19} />
          </span>
          <div>
            <div className="text-xs font-medium text-muted">{t("dash.community")}</div>
            <div className="text-lg font-semibold tabular-nums tracking-tight">
              {formatSpeed(c.upload_bytes_per_sec)} <span className="text-xs font-normal text-muted">{t("dash.networkSpeed")}</span>
            </div>
          </div>
        </div>
        <div className="flex flex-1 flex-wrap items-center gap-2 text-xs">
          <Pill>{t("dash.online", { n: online })}</Pill>
          <Pill>{t("dash.queue", { n: c.catalog.pending })}</Pill>
          {c.total_jobs_completed > 0 && (
            <Pill>{t("dash.totalJobs", { n: c.total_jobs_completed.toLocaleString(i18n.language) })}</Pill>
          )}
          {c.total_bytes_uploaded > 0 && (
            <Pill>{t("dash.totalUploaded", { size: formatBytes(c.total_bytes_uploaded) })}</Pill>
          )}
          {me && (
            <Pill strong>
              <Trophy size={12} /> {t("dash.position", { n: me.position })}
            </Pill>
          )}
        </div>
        {c.ranking.length > 0 && (
          <Button variant="ghost" className="h-8 px-3 text-xs" onClick={() => setOpen(!open)}>
            {open ? t("dash.hideRanking") : t("dash.showRanking")}
          </Button>
        )}
      </div>
      {open && (
        <div className="fade-in border-t border-line">
          <ol className="divide-y divide-line">
            {rows.map((r) => (
              <RankRow key={r.position} r={r} />
            ))}
            {pinned && (
              <>
                <li className="px-5 py-1 text-center text-xs text-muted" aria-hidden>…</li>
                <RankRow r={pinned} />
              </>
            )}
          </ol>
          {pages > 1 && (
            <div className="flex items-center justify-between gap-2 border-t border-line px-3 py-2 text-xs text-muted">
              <Button variant="ghost" className="h-8 w-8 shrink-0 px-0!" aria-label={t("dash.prev")} disabled={current === 0} onClick={() => setPage(current - 1)}>
                <ChevronLeft size={16} />
              </Button>
              <span className="tabular-nums">{t("dash.page", { n: current + 1, total: pages })}</span>
              {myPage !== null && myPage !== current && (
                <Button variant="ghost" className="h-8 px-2.5 text-xs" onClick={() => setPage(myPage)}>
                  {t("dash.goToMe")}
                </Button>
              )}
              <Button variant="ghost" className="h-8 w-8 shrink-0 px-0!" aria-label={t("dash.next")} disabled={current >= pages - 1} onClick={() => setPage(current + 1)}>
                <ChevronRight size={16} />
              </Button>
            </div>
          )}
        </div>
      )}
    </Card>
  );
}

const RANK_PAGE = 10;

function RankRow({ r }: { r: CommunityOverview["ranking"][number] }) {
  const { t } = useTranslation();
  return (
    <li className={`flex items-center gap-3 px-5 py-2.5 text-sm ${r.you ? "bg-violet-50/70 dark:bg-violet-500/10" : ""}`}>
      <span className="w-6 text-center font-semibold tabular-nums text-muted">{r.position <= 3 ? ["🥇", "🥈", "🥉"][r.position - 1] : r.position}</span>
      <span className="min-w-0 flex-1 truncate font-medium">
        {r.nick ? `@${r.nick}` : t("dash.anon")}
        {r.you && <span className="ml-1.5 text-xs font-normal text-violet-600 dark:text-violet-400">({t("dash.you")})</span>}
      </span>
      <span className="text-xs text-muted">{t("dash.jobs", { n: r.jobs_completed })}</span>
      <span className="w-20 text-right font-medium tabular-nums">{formatBytes(r.bytes_uploaded)}</span>
    </li>
  );
}

function Pill({ children, strong }: { children: React.ReactNode; strong?: boolean }) {
  return (
    <span className={`inline-flex items-center gap-1 rounded-full px-2.5 py-1 font-medium ${strong ? "bg-amber-100 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300" : "bg-field text-muted ring-1 ring-line"}`}>
      {children}
    </span>
  );
}
