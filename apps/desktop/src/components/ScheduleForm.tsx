// Working hours, days and upload limits (the worker's `schedule` block).
import { Plus, X } from "lucide-react";
import { useTranslation } from "react-i18next";
import { DAYS, formatBytes, type Day, type SchedulePolicy } from "../lib/ipc";
import { Button, Field, Input, Switch } from "./ui";

export interface ScheduleDraft {
  onlyHours: boolean;
  windows: { start: string; end: string }[];
  days: Day[];
  /** GB as typed; empty = no limit. */
  dailyGB: string;
  totalGB: string;
}

const GB = 1e9;
const hhmm = (t: string) => t.slice(0, 5);
const gbText = (b: number | null | undefined) => (b ? String(Math.round((b / GB) * 100) / 100) : "");
const bytesOf = (gb: string) => {
  const n = Number(gb.replace(",", "."));
  return gb.trim() && Number.isFinite(n) && n > 0 ? Math.round(n * GB) : null;
};

/** The browser's IANA zone: in web mode the server is often in UTC. */
export const browserZone = () => Intl.DateTimeFormat().resolvedOptions().timeZone || null;

export function scheduleDraft(p: SchedulePolicy | null | undefined): ScheduleDraft {
  const windows = (p?.allowed_windows ?? []).map((w) => ({ start: hhmm(w.start), end: hhmm(w.end) }));
  return {
    onlyHours: windows.length > 0 || (p?.allowed_days?.length ?? 0) > 0,
    windows: windows.length ? windows : [{ start: "09:00", end: "23:00" }],
    days: p?.allowed_days ?? [],
    dailyGB: gbText(p?.daily_upload_limit),
    totalGB: gbText(p?.stop_after_upload),
  };
}

/** Merges the draft into the saved policy, keeping fields this form does not show (breaks…). */
export function schedulePolicy(prev: SchedulePolicy | null | undefined, d: ScheduleDraft): SchedulePolicy {
  const windows = d.onlyHours ? d.windows.filter((w) => w.start && w.end && w.start !== w.end).map((w) => ({ start: `${w.start}:00`, end: `${w.end}:00` })) : [];
  return {
    ...prev,
    allowed_windows: windows,
    allowed_days: d.onlyHours ? d.days : [],
    timezone: prev?.timezone ?? browserZone(),
    daily_upload_limit: bytesOf(d.dailyGB),
    stop_after_upload: bytesOf(d.totalGB),
  };
}

export function ScheduleForm({ value, onChange, timezone, uploadedSinceReset, onResetCap, busy }: {
  value: ScheduleDraft;
  onChange: (d: ScheduleDraft) => void;
  timezone: string | null;
  uploadedSinceReset: number;
  onResetCap: () => void;
  busy?: boolean;
}) {
  const { t } = useTranslation();
  const set = (p: Partial<ScheduleDraft>) => onChange({ ...value, ...p });
  const setWindow = (i: number, p: Partial<{ start: string; end: string }>) => set({ windows: value.windows.map((w, j) => (j === i ? { ...w, ...p } : w)) });
  const toggleDay = (d: Day) => set({ days: value.days.includes(d) ? value.days.filter((x) => x !== d) : DAYS.filter((x) => x === d || value.days.includes(x)) });

  return (
    <div className="space-y-4">
      <Switch checked={value.onlyHours} onChange={(onlyHours) => set({ onlyHours })} label={t("settings.onlyHours")} hint={t("settings.onlyHoursHint")} />
      {value.onlyHours && (
        <div className="fade-in space-y-3 rounded-xl border border-line p-3.5">
          {value.windows.map((w, i) => (
            <div key={i} className="flex flex-wrap items-end gap-2">
              <label className="flex-1 text-xs text-muted">
                {t("settings.from")}
                <Input type="time" value={w.start} onChange={(e) => setWindow(i, { start: e.target.value })} className="mt-1" />
              </label>
              <label className="flex-1 text-xs text-muted">
                {t("settings.to")}
                <Input type="time" value={w.end} onChange={(e) => setWindow(i, { end: e.target.value })} className="mt-1" />
              </label>
              {value.windows.length > 1 && (
                <Button variant="ghost" className="h-10 w-10 shrink-0 px-0!" aria-label={t("settings.removeWindow")} onClick={() => set({ windows: value.windows.filter((_, j) => j !== i) })}>
                  <X size={15} />
                </Button>
              )}
              {w.start && w.end && w.end < w.start && <p className="w-full text-xs text-muted">{t("settings.crossMidnight")}</p>}
            </div>
          ))}
          <Button variant="ghost" className="h-8 px-2.5 text-xs" icon={<Plus size={14} />} onClick={() => set({ windows: [...value.windows, { start: "00:00", end: "08:00" }] })}>
            {t("settings.addWindow")}
          </Button>
          <Field label={t("settings.days")} hint={t("settings.daysHint")}>
            <div className="grid grid-cols-7 gap-1.5">
              {DAYS.map((d) => (
                <button
                  key={d}
                  type="button"
                  aria-pressed={value.days.includes(d)}
                  onClick={() => toggleDay(d)}
                  className={`h-9 rounded-lg border text-xs font-semibold ${value.days.includes(d) ? "border-violet-500 bg-violet-50 text-violet-700 dark:bg-violet-500/10 dark:text-violet-300" : "border-line bg-card text-muted"}`}
                >
                  {t(`settings.dayShort.${d}`)}
                </button>
              ))}
            </div>
          </Field>
          {timezone && <p className="text-xs text-muted">{t("settings.timezone", { tz: timezone })}</p>}
        </div>
      )}
      <Field label={t("settings.daily")} hint={t("settings.dailyHint")}>
        <Input type="number" min={0} step={1} inputMode="decimal" value={value.dailyGB} onChange={(e) => set({ dailyGB: e.target.value })} />
      </Field>
      <Field label={t("settings.total")} hint={t("settings.totalHint")}>
        <Input type="number" min={0} step={1} inputMode="decimal" value={value.totalGB} onChange={(e) => set({ totalGB: e.target.value })} />
      </Field>
      <div className="flex items-center justify-between gap-3 text-xs text-muted">
        <span>{t("settings.sinceReset", { size: formatBytes(uploadedSinceReset) })}</span>
        <Button variant="ghost" className="h-7 shrink-0 px-2.5 text-xs" onClick={onResetCap} disabled={busy || uploadedSinceReset === 0}>
          {t("settings.resetCap")}
        </Button>
      </div>
    </div>
  );
}
