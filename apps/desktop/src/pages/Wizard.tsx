import { Button, Card, Input, Label } from "@reborn/ui";
import { CheckCircle2, XCircle } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, normalizeNick, units, type WorkerConfig } from "../lib/ipc";

function Result({ ok, text }: { ok: boolean; text: string }) {
  return (
    <p className={`mt-3 flex items-center gap-2 text-sm ${ok ? "text-emerald-700" : "text-red-600"}`}>
      {ok ? <CheckCircle2 size={16} /> : <XCircle size={16} />} {text}
    </p>
  );
}

export default function Wizard({ onDone, keyring }: { onDone: () => void; keyring: boolean }) {
  const { t, i18n } = useTranslation();
  const [step, setStep] = useState(1);
  const [cfg, setCfg] = useState<WorkerConfig | null>(null);
  const [apikey, setApikey] = useState("");
  const [adMsg, setAdMsg] = useState<{ ok: boolean; text: string } | null>(null);
  // Default group (D30): alt.binaries.flowed is a regular binaries group
  // where most posts are obfuscated; alt.binaries.test is meant for tests.
  const [nn, setNn] = useState({ host: "", port: 563, tls: true, user: "", pass: "", group: "alt.binaries.flowed", conns: 8 });
  const [nnMsg, setNnMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const [mode, setMode] = useState<"standalone" | "collab">("standalone");
  const [nickText, setNickText] = useState("");
  const [down, setDown] = useState(0);
  const [up, setUp] = useState(0);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    ipc.getConfig().then(setCfg);
  }, []);
  if (!cfg) return null;

  const saveSecret = async (kind: "alldebrid" | "usenet", v: string, profile?: string) => {
    try {
      await ipc.setSecret(kind, v, profile);
    } catch (e) {
      if (String(e) !== "no_keyring") throw e;
    }
  };

  const testAd = async () => {
    setBusy(true);
    try {
      await saveSecret("alldebrid", apikey);
      const a = await ipc.checkAlldebrid();
      setAdMsg({ ok: true, text: `${t("wizard.ok", { user: a.username })}${a.premium ? ` · ${t("wizard.premium")}` : ""}` });
    } catch (e) {
      setAdMsg({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const testNn = async () => {
    setBusy(true);
    try {
      const profile = {
        name: "main",
        host: nn.host.trim(),
        port: nn.port,
        tls: nn.tls,
        username: nn.user.trim() || null,
        max_connections: nn.conns,
        newsgroups: [nn.group.trim()],
        segment_size: 716800,
        ca_pem: null,
      };
      const next = { ...cfg, usenet_profiles: [...cfg.usenet_profiles.filter((p) => p.name !== "main"), profile], active_usenet_profile: "main" };
      await ipc.saveConfig(next);
      setCfg(next);
      if (nn.pass) await saveSecret("usenet", nn.pass, "main");
      const r = await ipc.checkUsenet();
      const txt = r.posting_allowed === true ? t("wizard.postingYes") : r.posting_allowed === false ? t("wizard.postingNo") : t("wizard.postingUnknown");
      setNnMsg({ ok: r.posting_allowed !== false, text: txt });
    } catch (e) {
      setNnMsg({ ok: false, text: String(e) });
    } finally {
      setBusy(false);
    }
  };

  const nick = normalizeNick(nickText);
  const finish = async () => {
    const next = { ...cfg, nick: mode === "collab" && nick ? nick : (cfg.nick ?? null), language: i18n.language.startsWith("es") ? "es" : "en", limits: { ...cfg.limits, download: units.toBytesPerSec(down, "MB/s"), upload: units.toBytesPerSec(up, "MB/s") } };
    await ipc.saveConfig(next);
    onDone();
  };

  const canNext = (step === 1 && adMsg?.ok) || (step === 2 && nnMsg?.ok) || (step === 3 && (mode === "standalone" || nick !== undefined)) || step >= 4;
  return (
    <div className="mx-auto max-w-xl p-4 sm:p-8">
      <h1 className="text-xl font-semibold">{t("wizard.title")}</h1>
      <p className="mb-4 text-sm text-slate-500">{t("wizard.step", { n: step })}</p>
      <Card>
        {step === 1 && (
          <>
            <h2 className="mb-2 font-semibold">{t("wizard.s1")}</h2>
            <p className="mb-3 text-sm text-slate-600 dark:text-slate-400">{t("wizard.s1help")}</p>
            {!keyring && <p className="mb-3 text-sm text-amber-700">{t("wizard.noKeyring")}</p>}
            <Label htmlFor="k">{t("wizard.apikey")}</Label>
            <Input id="k" type="password" autoComplete="off" value={apikey} onChange={(e) => setApikey(e.target.value)} />
            <Button className="mt-3" variant="secondary" disabled={!apikey || busy} onClick={testAd}>
              {t("wizard.validate")}
            </Button>
            {adMsg && <Result {...adMsg} />}
          </>
        )}
        {step === 2 && (
          <>
            <h2 className="mb-2 font-semibold">{t("wizard.s2")}</h2>
            <p className="mb-3 text-sm text-slate-600 dark:text-slate-400">{t("wizard.s2help")}</p>
            <div className="grid grid-cols-3 gap-3">
              <div className="col-span-2">
                <Label>{t("wizard.host")}</Label>
                <Input value={nn.host} placeholder="news.example.com" onChange={(e) => setNn({ ...nn, host: e.target.value })} />
              </div>
              <div>
                <Label>{t("wizard.port")}</Label>
                <Input type="number" value={nn.port} onChange={(e) => setNn({ ...nn, port: Number(e.target.value) })} />
              </div>
              <div className="col-span-3 flex items-center gap-2">
                <input id="tls" type="checkbox" checked={nn.tls} onChange={(e) => setNn({ ...nn, tls: e.target.checked, port: e.target.checked ? 563 : 119 })} />
                <label htmlFor="tls" className="text-sm">
                  {t("wizard.tls")}
                </label>
              </div>
              <div className="col-span-3 sm:col-span-1">
                <Label>{t("wizard.user")}</Label>
                <Input value={nn.user} autoComplete="off" onChange={(e) => setNn({ ...nn, user: e.target.value })} />
              </div>
              <div className="col-span-3 sm:col-span-2">
                <Label>{t("wizard.pass")}</Label>
                <Input type="password" autoComplete="off" value={nn.pass} onChange={(e) => setNn({ ...nn, pass: e.target.value })} />
              </div>
              <div className="col-span-2">
                <Label>{t("wizard.group")}</Label>
                <Input value={nn.group} onChange={(e) => setNn({ ...nn, group: e.target.value })} />
              </div>
              <div>
                <Label>{t("wizard.conns")}</Label>
                <Input type="number" min={1} max={50} value={nn.conns} onChange={(e) => setNn({ ...nn, conns: Number(e.target.value) })} />
              </div>
            </div>
            <Button className="mt-3" variant="secondary" disabled={!nn.host || busy} onClick={testNn}>
              {t("wizard.validate")}
            </Button>
            {nnMsg && <Result {...nnMsg} />}
          </>
        )}
        {step === 3 && (
          <>
            <h2 className="mb-3 font-semibold">{t("wizard.s3")}</h2>
            {(["standalone", "collab"] as const).map((m) => (
              <label key={m} className={`mb-2 block cursor-pointer rounded-lg border p-3 ${mode === m ? "border-sky-500 bg-sky-50 dark:bg-sky-900/20" : "border-slate-200 dark:border-slate-700"}`}>
                <input type="radio" className="mr-2" checked={mode === m} onChange={() => setMode(m)} />
                <span className="font-medium">{t(`wizard.${m}`)}</span>
                <p className="ml-6 text-sm text-slate-500">{t(`wizard.${m}Help`)}</p>
              </label>
            ))}
            {mode === "collab" && (
              <div className="mt-3">
                <Label htmlFor="nick">{t("nick.label")}</Label>
                <Input id="nick" autoComplete="off" maxLength={40} value={nickText} placeholder="@" aria-invalid={nick === undefined} onChange={(e) => setNickText(e.target.value)} />
                <p className={`mt-1 text-xs ${nick === undefined ? "text-red-600" : "text-slate-500"}`}>{nick === undefined ? t("nick.invalid") : t("nick.help")}</p>
              </div>
            )}
          </>
        )}
        {step === 4 && (
          <>
            <h2 className="mb-2 font-semibold">{t("wizard.s4")}</h2>
            <p className="mb-3 text-sm text-slate-500">{t("wizard.s4help")}</p>
            <div className="grid grid-cols-2 gap-3">
              <div>
                <Label>{t("set.down")} (MB/s)</Label>
                <Input type="number" min={0} value={down} onChange={(e) => setDown(Number(e.target.value))} />
              </div>
              <div>
                <Label>{t("set.up")} (MB/s)</Label>
                <Input type="number" min={0} value={up} onChange={(e) => setUp(Number(e.target.value))} />
              </div>
            </div>
            <p className="mt-3 text-xs text-slate-500">{t("set.note")}</p>
          </>
        )}
        {step === 5 && (
          <>
            <h2 className="mb-2 font-semibold">{t("wizard.s5")}</h2>
            <ul className="space-y-1 text-sm">
              <li>✓ AllDebrid</li>
              <li>
                ✓ Usenet: {nn.host}:{nn.port} · {nn.group}
              </li>
              <li>
                ✓ {t(`wizard.${mode}`)}
                {mode === "collab" && nick ? ` · ${nick}` : ""}
              </li>
              <li>
                ↓ {down || t("common.unlimited")} {down ? "MB/s" : ""} · ↑ {up || t("common.unlimited")} {up ? "MB/s" : ""}
              </li>
            </ul>
            <p className="mt-3 text-sm">{t("wizard.summaryReady")}</p>
          </>
        )}
        <div className="mt-6 flex justify-between">
          <Button variant="ghost" disabled={step === 1} onClick={() => setStep(step - 1)}>
            {t("wizard.back")}
          </Button>
          {step < 5 ? (
            <Button disabled={!canNext} onClick={() => setStep(step + 1)}>
              {t("wizard.next")}
            </Button>
          ) : (
            <Button onClick={finish}>{t("wizard.finish")}</Button>
          )}
        </div>
      </Card>
    </div>
  );
}
