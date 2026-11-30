import { Button, Card, CardTitle, Input, Label } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, units, type WorkerConfig } from "../lib/ipc";

type Unit = "KB/s" | "MB/s" | "Mbps";
const DAYS = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
const GB = 1e9;

function num(v: string): number | null {
  const n = Number(v);
  return v.trim() === "" || !Number.isFinite(n) || n <= 0 ? null : n;
}

function SpeedInput({ label, bytes, onChange }: { label: string; bytes: number; onChange: (b: number) => void }) {
  const { t } = useTranslation();
  const [unit, setUnit] = useState<Unit>("MB/s");
  const shown = bytes ? (unit === "KB/s" ? bytes / 1e3 : unit === "MB/s" ? bytes / 1e6 : (bytes * 8) / 1e6) : 0;
  return (
    <div>
      <Label>{label}</Label>
      <div className="flex gap-2">
        <Input type="number" min={0} step="any" value={Math.round(shown * 100) / 100} onChange={(e) => onChange(units.toBytesPerSec(Number(e.target.value), unit))} />
        <select className="rounded-md border border-slate-300 bg-transparent px-2 text-sm dark:border-slate-700" value={unit} onChange={(e) => setUnit(e.target.value as Unit)}>
          <option>KB/s</option>
          <option>MB/s</option>
          <option>Mbps</option>
        </select>
      </div>
      {bytes === 0 && <p className="mt-1 text-xs text-slate-500">{t("common.unlimited")}</p>}
    </div>
  );
}

export default function Settings({ onSaved }: { onSaved: () => void }) {
  const { t, i18n } = useTranslation();
  const [cfg, setCfg] = useState<WorkerConfig | null>(null);
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [newKey, setNewKey] = useState("");
  const [newPass, setNewPass] = useState("");
  const [nnMsg, setNnMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [testing, setTesting] = useState(false);
  useEffect(() => {
    ipc.getConfig().then(setCfg);
  }, []);
  if (!cfg) return null;
  const s = cfg.schedule;
  const setS = (p: Partial<typeof s>) => setCfg({ ...cfg, schedule: { ...s, ...p } });
  const win = s.allowed_windows[0];
  const profile = cfg.usenet_profiles.find((p) => p.name === cfg.active_usenet_profile);
  const setP = (patch: Partial<NonNullable<typeof profile>>) =>
    profile && setCfg({ ...cfg, usenet_profiles: cfg.usenet_profiles.map((p) => (p.name === profile.name ? { ...p, ...patch } : p)) });

  // Saves the configuration and any new secrets; throws on error.
  const persist = async () => {
    await ipc.saveConfig(cfg);
    if (newKey) await ipc.setSecret("alldebrid", newKey).catch((e) => (String(e) === "no_keyring" ? undefined : Promise.reject(e)));
    if (newPass && profile) await ipc.setSecret("usenet", newPass, profile.name).catch((e) => (String(e) === "no_keyring" ? undefined : Promise.reject(e)));
    setNewKey("");
    setNewPass("");
    i18n.changeLanguage(cfg.language);
    onSaved();
  };

  const save = async () => {
    try {
      await persist();
      setMsg({ ok: true, text: t("set.saved") });
    } catch (e) {
      setMsg({ ok: false, text: String(e) });
    }
  };

  // Same check as the setup wizard. The backend tests the saved profile,
  // so the current values are saved first (the button says so).
  const testUsenet = async () => {
    setTesting(true);
    setNnMsg(null);
    try {
      await persist();
      const r = await ipc.checkUsenet();
      const txt = r.posting_allowed === true ? t("wizard.postingYes") : r.posting_allowed === false ? t("wizard.postingNo") : t("wizard.postingUnknown");
      setNnMsg({ ok: r.posting_allowed !== false, text: txt });
    } catch (e) {
      setNnMsg({ ok: false, text: String(e) });
    } finally {
      setTesting(false);
    }
  };

  const gbField = (label: string, value: number | null, set: (v: number | null) => void) => (
    <div>
      <Label>{label}</Label>
      <Input type="number" min={0} step="any" value={value ? value / GB : ""} placeholder="—" onChange={(e) => set(num(e.target.value) ? Math.round(num(e.target.value)! * GB) : null)} />
    </div>
  );
  const minField = (label: string, value: number | null, set: (v: number | null) => void) => (
    <div>
      <Label>{label}</Label>
      <Input type="number" min={0} value={value ?? ""} placeholder="—" onChange={(e) => set(num(e.target.value) ? Math.round(num(e.target.value)!) : null)} />
    </div>
  );

  return (
    <div className="max-w-3xl space-y-4">
      <Card>
        <CardTitle>{t("set.speed")}</CardTitle>
        <div className="grid gap-3 sm:grid-cols-3">
          <SpeedInput label={t("set.down")} bytes={cfg.limits.download} onChange={(b) => setCfg({ ...cfg, limits: { ...cfg.limits, download: b } })} />
          <SpeedInput label={t("set.up")} bytes={cfg.limits.upload} onChange={(b) => setCfg({ ...cfg, limits: { ...cfg.limits, upload: b } })} />
          <div>
            <Label>{t("set.buffer")}</Label>
            <Input
              type="number"
              min={8}
              max={1024}
              value={Math.round(cfg.limits.buffer_budget / (1024 * 1024))}
              onChange={(e) => setCfg({ ...cfg, limits: { ...cfg.limits, buffer_budget: Math.max(8, Number(e.target.value)) * 1024 * 1024 } })}
            />
          </div>
        </div>
      </Card>
      <Card>
        <CardTitle>{t("set.breaks")}</CardTitle>
        <div className="grid gap-3 sm:grid-cols-2">
          {minField(t("set.afterJob"), s.break_after_job_minutes, (v) => setS({ break_after_job_minutes: v }))}
          {gbField(t("set.afterGb"), s.break_after_bytes, (v) => setS({ break_after_bytes: v }))}
          {minField(t("set.afterActive"), s.break_after_active_minutes, (v) => setS({ break_after_active_minutes: v }))}
          {minField(t("set.breakLen"), s.break_minutes, (v) => setS({ break_minutes: v }))}
        </div>
      </Card>
      <Card>
        <CardTitle>{t("set.quotas")}</CardTitle>
        <div className="grid gap-3 sm:grid-cols-3">
          {gbField(t("set.maxDown"), s.daily_download_limit, (v) => setS({ daily_download_limit: v }))}
          {gbField(t("set.maxUp"), s.daily_upload_limit, (v) => setS({ daily_upload_limit: v }))}
          {minField(t("set.maxActive"), s.max_active_minutes_per_day, (v) => setS({ max_active_minutes_per_day: v }))}
        </div>
      </Card>
      <Card>
        <CardTitle>{t("set.schedule")}</CardTitle>
        <div className="grid gap-3 sm:grid-cols-3">
          <div>
            <Label>{t("set.from")}</Label>
            <Input type="time" value={win?.start.slice(0, 5) ?? ""} onChange={(e) => setS({ allowed_windows: e.target.value ? [{ start: `${e.target.value}:00`, end: win?.end ?? "23:59:00" }] : [] })} />
          </div>
          <div>
            <Label>{t("set.to")}</Label>
            <Input type="time" value={win?.end.slice(0, 5) ?? ""} onChange={(e) => setS({ allowed_windows: e.target.value ? [{ start: win?.start ?? "00:00:00", end: `${e.target.value}:00` }] : [] })} />
          </div>
          <div>
            <Label>{t("set.tz")}</Label>
            <Input value={s.timezone ?? ""} placeholder="Europe/Madrid" onChange={(e) => setS({ timezone: e.target.value.trim() || null })} />
          </div>
        </div>
        <Label className="mt-3">{t("set.days")}</Label>
        <div className="flex gap-1">
          {DAYS.map((d) => {
            const on = s.allowed_days.length === 0 || s.allowed_days.includes(d);
            return (
              <button
                key={d}
                className={`h-9 w-9 rounded-md text-sm ${on ? "bg-sky-600 text-white" : "bg-slate-100 text-slate-500 dark:bg-slate-800"}`}
                onClick={() => {
                  const base = s.allowed_days.length === 0 ? DAYS : s.allowed_days;
                  const next = on ? base.filter((x) => x !== d) : [...base, d];
                  setS({ allowed_days: next.length === 7 ? [] : next });
                }}
              >
                {t(`set.dayNames.${d}`)}
              </button>
            );
          })}
        </div>
        <p className="mt-3 text-xs text-slate-500">{t("set.note")}</p>
      </Card>
      <Card>
        <CardTitle>{t("set.publish")}</CardTitle>
        <div className="grid gap-3 sm:grid-cols-2">
          <div>
            <Label>{t("set.naming")}</Label>
            <select className="h-9 w-full rounded-md border border-slate-300 bg-transparent px-2 text-sm dark:border-slate-700" value={cfg.naming} onChange={(e) => setCfg({ ...cfg, naming: e.target.value as "original" | "random" })}>
              <option value="original">{t("set.original")}</option>
              <option value="random">{t("set.random")}</option>
            </select>
          </div>
          {profile && (
            <div>
              <Label>{t("set.segment")}</Label>
              <Input
                type="number"
                min={100}
                max={4096}
                value={Math.round(profile.segment_size / 1024)}
                onChange={(e) => setP({ segment_size: Number(e.target.value) * 1024 })}
              />
            </div>
          )}
        </div>
      </Card>
      {profile && (
        <Card>
          <CardTitle>{t("set.usenet")}</CardTitle>
          <div className="grid gap-3 sm:grid-cols-2">
            <div>
              <Label>{t("wizard.host")}</Label>
              <Input value={profile.host} onChange={(e) => setP({ host: e.target.value.trim() })} />
            </div>
            <div>
              <Label>{t("wizard.port")}</Label>
              <Input type="number" min={1} max={65535} value={profile.port} onChange={(e) => setP({ port: Number(e.target.value) })} />
            </div>
            <div>
              <Label>{t("wizard.user")}</Label>
              <Input autoComplete="off" value={profile.username ?? ""} onChange={(e) => setP({ username: e.target.value.trim() || null })} />
            </div>
            <div>
              <Label>{t("wizard.conns")}</Label>
              <Input type="number" min={1} max={100} value={profile.max_connections} onChange={(e) => setP({ max_connections: Number(e.target.value) })} />
            </div>
            <div className="sm:col-span-2">
              <Label>{t("set.groups")}</Label>
              <Input
                value={profile.newsgroups.join(", ")}
                onChange={(e) => setP({ newsgroups: e.target.value.split(",").map((g) => g.trim()).filter(Boolean) })}
              />
            </div>
            <label className="flex items-center gap-2 text-sm">
              <input type="checkbox" checked={profile.tls} onChange={(e) => setP({ tls: e.target.checked })} />
              {t("wizard.tls")}
            </label>
          </div>
          <div className="mt-3 flex flex-wrap items-center gap-3">
            <Button variant="secondary" disabled={!profile.host || testing} onClick={testUsenet}>
              {t("set.testUsenet")}
            </Button>
            {nnMsg && <span className={`text-sm ${nnMsg.ok ? "text-emerald-700" : "text-red-600"}`}>{nnMsg.text}</span>}
          </div>
        </Card>
      )}
      <Card>
        <CardTitle>{t("set.accounts")}</CardTitle>
        <div className="grid gap-3 sm:grid-cols-2">
          <div>
            <Label>{t("set.changeKey")}</Label>
            <Input type="password" autoComplete="off" value={newKey} onChange={(e) => setNewKey(e.target.value)} />
          </div>
          <div>
            <Label>{t("set.changePass")}</Label>
            <Input type="password" autoComplete="off" value={newPass} onChange={(e) => setNewPass(e.target.value)} />
          </div>
          <div>
            <Label>{t("set.language")}</Label>
            <select className="h-9 w-full rounded-md border border-slate-300 bg-transparent px-2 text-sm dark:border-slate-700" value={cfg.language} onChange={(e) => setCfg({ ...cfg, language: e.target.value })}>
              <option value="es">Español</option>
              <option value="en">English</option>
            </select>
          </div>
        </div>
      </Card>
      <div className="flex items-center gap-3">
        <Button onClick={save}>{t("set.save")}</Button>
        {msg && <span className={`text-sm ${msg.ok ? "text-emerald-700" : "text-red-600"}`}>{msg.text}</span>}
      </div>
    </div>
  );
}
