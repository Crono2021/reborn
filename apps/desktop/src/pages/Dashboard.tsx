// The one screen: what the app is doing, one main button, and the network.
import { openUrl } from "@tauri-apps/plugin-opener";
import { AlertTriangle, ArrowDown, ArrowDownUp, ArrowUp, Moon, Pause, Play, Plug, Radio, RotateCw, Search, Server, Settings2, ShieldCheck, Trophy, Users } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, Card, Logo, Notice, ProgressBar } from "../components/ui";
import { explainStatus, type FixTarget } from "../lib/errors";
import { formatBytes, formatSpeed, ipc, type CommunityOverview, type Overview } from "../lib/ipc";

type State = "uploading" | "waiting" | "paused" | "resting" | "stopped" | "problem";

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
  if (ov.availability.state !== "available") return "resting";
  if (ov.worker_job && (ov.connections_open > 0 || up > 0)) return "uploading";
  return "waiting";
}

const stateStyle: Record<State, { icon: typeof Radio; ring: string; dot: string }> = {
  uploading: { icon: ArrowUp, ring: "from-violet-500 to-indigo-500", dot: "bg-emerald-500" },
  waiting: { icon: Search, ring: "from-sky-400 to-violet-500", dot: "bg-sky-500" },
  paused: { icon: Pause, ring: "from-slate-400 to-slate-500", dot: "bg-slate-400" },
  resting: { icon: Moon, ring: "from-indigo-400 to-slate-500", dot: "bg-indigo-400" },
  stopped: { icon: Plug, ring: "from-slate-400 to-slate-500", dot: "bg-slate-400" },
  problem: { icon: AlertTriangle, ring: "from-amber-400 to-red-500", dot: "bg-red-500" },
};

export default function Dashboard({ ov, onSettings }: { ov: Overview; onSettings: (focus?: FixTarget) => void }) {
  const { t } = useTranslation();
  const speed = useSpeeds(ov);
  const state = stateOf(ov, speed.up);
  const [busy, setBusy] = useState(false);
  const style = stateStyle[state];
  const Icon = style.icon;

  async function primary() {
    setBusy(true);
    try {
      if (state === "paused") {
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
  const primaryLabel = state === "paused" ? t("dash.resume") : state === "stopped" ? t("dash.start") : state === "problem" ? t("dash.retry") : t("dash.pause");
  const primaryIcon = state === "paused" || state === "stopped" ? <Play size={16} /> : state === "problem" ? <RotateCw size={16} /> : <Pause size={16} />;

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

      {ov.update_available && (
        <Notice tone="info" action={<Button variant="secondary" className="h-8 px-3 text-xs" onClick={() => openUrl("https://github.com/sl13-dev/reborn/releases/latest")}>{t("dash.download")}</Button>}>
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
            <h1 className="text-2xl font-semibold tracking-tight">{t(`dash.states.${state}`)}</h1>
            <p className="mt-0.5 text-sm text-muted">{t(`dash.stateText.${state}`)}</p>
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

/** Usenet accounts in use and where uploads are checked. Hidden with a single account. */
function Accounts({ ov, onSettings }: { ov: Overview; onSettings: () => void }) {
  const { t } = useTranslation();
  const list = (ov.usenet_accounts ?? []).filter((a) => a.role);
  if (list.length < 2 && !ov.upload_check) return null;
  const check = list.find((a) => a.name === ov.upload_check);
  return (
    <div className="rounded-2xl border border-line bg-card px-4 py-3.5 shadow-card">
      <div className="flex items-center justify-between gap-2">
        <button type="button" onClick={onSettings} className="flex items-center gap-1.5 text-xs font-medium text-muted hover:text-ink">
          <Server size={15} />
          {t("accounts.dashTitle")}
        </button>
        <span className={`flex items-center gap-1 text-xs ${check ? "text-emerald-600 dark:text-emerald-400" : "text-muted"}`}>
          <ShieldCheck size={13} />
          {check ? t("accounts.checkOn", { name: check.host || check.name }) : t("accounts.checkNone")}
        </span>
      </div>
      <ul className="mt-2 flex flex-wrap gap-2">
        {list.map((a) => {
          const Icon = roleIcon[a.role!];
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
  const { t } = useTranslation();
  const [c, setC] = useState<CommunityOverview | null>(null);
  const [open, setOpen] = useState(false);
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
        <ol className="fade-in divide-y divide-line border-t border-line">
          {c.ranking.slice(0, 10).map((r) => (
            <li key={r.position} className={`flex items-center gap-3 px-5 py-2.5 text-sm ${r.you ? "bg-violet-50/70 dark:bg-violet-500/10" : ""}`}>
              <span className="w-6 text-center font-semibold tabular-nums text-muted">{r.position <= 3 ? ["🥇", "🥈", "🥉"][r.position - 1] : r.position}</span>
              <span className="min-w-0 flex-1 truncate font-medium">
                {r.nick ? `@${r.nick}` : t("dash.anon")}
                {r.you && <span className="ml-1.5 text-xs font-normal text-violet-600 dark:text-violet-400">({t("dash.you")})</span>}
              </span>
              <span className="text-xs text-muted">{t("dash.jobs", { n: r.jobs_completed })}</span>
              <span className="w-20 text-right font-medium tabular-nums">{formatBytes(r.bytes_uploaded)}</span>
            </li>
          ))}
        </ol>
      )}
    </Card>
  );
}

function Pill({ children, strong }: { children: React.ReactNode; strong?: boolean }) {
  return (
    <span className={`inline-flex items-center gap-1 rounded-full px-2.5 py-1 font-medium ${strong ? "bg-amber-100 text-amber-800 dark:bg-amber-500/15 dark:text-amber-300" : "bg-field text-muted ring-1 ring-line"}`}>
      {children}
    </span>
  );
}
