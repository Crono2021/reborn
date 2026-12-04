// Settings in a side panel: the two accounts, collaboration and general.
import { CloudDownload, Server, SlidersHorizontal, UploadCloud, Users } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import EnvSecretHelp from "../components/EnvSecretHelp";
import { UsenetForm, draftFrom, profileFrom, type UsenetDraft } from "../components/UsenetForm";
import { Button, Choice, Field, Input, More, Notice, PasswordInput, Section, Sheet, Switch } from "../components/ui";
import { explain, type FixTarget } from "../lib/errors";
import { ipc, isWeb, normalizeNick, PROFILE, type Overview, type SourceKind, type WorkerConfig } from "../lib/ipc";

export default function SettingsSheet({ ov, open, focus, onClose, onRecheck }: { ov: Overview; open: boolean; focus: FixTarget; onClose: () => void; onRecheck: () => Promise<unknown> }) {
  const { t, i18n } = useTranslation();
  const [cfg, setCfg] = useState<WorkerConfig | null>(null);
  const [source, setSource] = useState<SourceKind>("alldebrid");
  const [apiKey, setApiKey] = useState("");
  const [src, setSrc] = useState<UsenetDraft>(draftFrom());
  const [same, setSame] = useState(false);
  const [dst, setDst] = useState<UsenetDraft>(draftFrom());
  const [nick, setNick] = useState("");
  const [upMBs, setUpMBs] = useState(0);
  const [language, setLanguage] = useState("es");
  const [busy, setBusy] = useState(false);
  const [msg, setMsg] = useState<{ tone: "good" | "bad" | "warn"; text: string } | null>(null);
  const [confirmLeave, setConfirmLeave] = useState(false);
  const headless = isWeb() && !ov.keyring_available;
  const refs = { source: useRef<HTMLDivElement>(null), destination: useRef<HTMLDivElement>(null), token: useRef<HTMLDivElement>(null) };

  useEffect(() => {
    if (!open) return;
    setMsg(null);
    setApiKey("");
    setConfirmLeave(false);
    ipc.getConfig().then((c) => {
      setCfg(c);
      const find = (n: string | null | undefined) => c.usenet_profiles.find((p) => p.name === n) ?? null;
      const dest = find(c.active_usenet_profile);
      const srcP = find(c.source_usenet_profile) ?? dest;
      setSource(c.source ?? (ov.alldebrid_configured ? "alldebrid" : "usenet"));
      setSame(!c.source_usenet_profile || c.source_usenet_profile === c.active_usenet_profile);
      setSrc(draftFrom(srcP));
      setDst(draftFrom(dest));
      setNick(c.nick ?? "");
      setUpMBs(c.limits.upload ? Math.round((c.limits.upload / 1e6) * 10) / 10 : 0);
      setLanguage(c.language);
    });
  }, [open, ov.alldebrid_configured]);

  useEffect(() => {
    if (open && focus && cfg) refs[focus].current?.scrollIntoView({ behavior: "smooth", block: "start" });
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, focus, cfg]);

  if (!cfg) return null;

  const destName = cfg.active_usenet_profile ?? PROFILE.destination;
  const srcName = same ? destName : cfg.source_usenet_profile && cfg.source_usenet_profile !== destName ? cfg.source_usenet_profile : PROFILE.source;

  function build(): WorkerConfig {
    const keep = cfg!.usenet_profiles.filter((p) => p.name !== destName && p.name !== srcName);
    const prev = (n: string) => cfg!.usenet_profiles.find((p) => p.name === n);
    const profiles = [profileFrom(destName, dst, prev(destName))];
    if (source === "usenet" && !same) profiles.push(profileFrom(srcName, { ...src, group: dst.group, segmentKb: dst.segmentKb }, prev(srcName)));
    return {
      ...cfg!,
      language,
      nick: normalizeNick(nick) ?? null,
      source,
      usenet_profiles: [...keep, ...profiles],
      active_usenet_profile: destName,
      source_usenet_profile: source === "usenet" && !same ? srcName : null,
      limits: { ...cfg!.limits, upload: Math.max(0, Math.round(upMBs * 1e6)) },
    };
  }

  async function storeSecrets() {
    if (headless) return;
    const put = async (kind: "alldebrid" | "usenet", v: string, p?: string) => {
      try {
        await ipc.setSecret(kind, v, p);
      } catch (e) {
        if (String(e) !== "no_keyring") throw e;
        setMsg({ tone: "warn", text: t("err.noKeyring") });
      }
    };
    if (apiKey.trim()) await put("alldebrid", apiKey);
    if (dst.pass) await put("usenet", dst.pass, destName);
    if (source === "usenet" && !same && src.pass) await put("usenet", src.pass, srcName);
  }

  async function save() {
    if (normalizeNick(nick) === undefined) return setMsg({ tone: "bad", text: t("err.nick") });
    setBusy(true);
    setMsg(null);
    try {
      const next = build();
      await storeSecrets();
      await ipc.saveConfig(next, true);
      setCfg(next);
      if (language !== i18n.language) i18n.changeLanguage(language);
      setMsg((m) => m ?? { tone: "good", text: t("settings.saved") });
    } catch (e) {
      setMsg({ tone: "bad", text: t(`err.${explain(e).key}`) });
    } finally {
      setBusy(false);
    }
  }

  async function test(role: "source" | "destination") {
    setBusy(true);
    setMsg(null);
    try {
      const next = build();
      await storeSecrets();
      await ipc.saveConfig(next);
      setCfg(next);
      if (role === "source" && source === "alldebrid") await ipc.checkAlldebrid();
      else {
        const r = await ipc.checkUsenet(role);
        if (role === "destination" && r.posting_allowed === false) return setMsg({ tone: "bad", text: t("err.cannotPost") });
      }
      setMsg({ tone: "good", text: t("settings.testOk") });
    } catch (e) {
      setMsg({ tone: "bad", text: t(`err.${explain(e, role).key}`) });
    } finally {
      setBusy(false);
    }
  }

  async function leave() {
    setBusy(true);
    try {
      await ipc.leave();
      onClose();
    } finally {
      setBusy(false);
    }
  }

  return (
    <Sheet
      open={open}
      onClose={onClose}
      title={t("settings.title")}
      footer={
        <div className="space-y-2">
          {msg && <Notice tone={msg.tone}>{msg.text}</Notice>}
          <Button onClick={save} loading={busy} className="w-full">
            {t("settings.save")}
          </Button>
        </div>
      }
    >
      <div ref={refs.source}>
        <Section title={t("settings.source")} icon={<CloudDownload size={16} />} aside={<TestButton onClick={() => test("source")} disabled={busy} />}>
          <div className="grid grid-cols-2 gap-2">
            <Choice selected={source === "alldebrid"} onClick={() => setSource("alldebrid")} icon={<CloudDownload size={16} />} title="AllDebrid" text="" />
            <Choice selected={source === "usenet"} onClick={() => setSource("usenet")} icon={<Server size={16} />} title="Usenet" text="" />
          </div>
          {source === "alldebrid" ? (
            headless ? <EnvSecretHelp name="REBORN_ALLDEBRID_API_KEY_FILE" onRecheck={onRecheck} /> :
              <Field label={t("settings.apikey")}><PasswordInput value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder={ov.alldebrid_configured ? t("settings.apikeyKept") : ""} /></Field>
          ) : (
            <>
              <Switch checked={same} onChange={setSame} label={t("settings.same")} hint={t("setup.destination.sameHint")} />
              {!same && <><UsenetForm value={src} onChange={setSrc} passKept={cfg.usenet_profiles.some((p) => p.name === srcName)} hidePassword={headless} />
                {headless && <EnvSecretHelp name={`REBORN_USENET_${srcName.replaceAll("-", "_").toUpperCase()}_PASSWORD_FILE`} onRecheck={onRecheck} />}</>}
            </>
          )}
        </Section>
      </div>

      <div ref={refs.destination}>
        <Section title={t("settings.destination")} icon={<UploadCloud size={16} />} aside={<TestButton onClick={() => test("destination")} disabled={busy} />}>
          <UsenetForm value={dst} onChange={setDst} passKept={ov.destination_configured} showGroup hidePassword={headless} />
          {headless && <EnvSecretHelp name={`REBORN_USENET_${destName.replaceAll("-", "_").toUpperCase()}_PASSWORD_FILE`} onRecheck={onRecheck} />}
        </Section>
      </div>

      <div ref={refs.token}>
        <Section title={t("settings.uploader")} icon={<Users size={16} />}>
          {headless && <EnvSecretHelp name="REBORN_COORDINATOR_TOKEN_FILE" onRecheck={onRecheck} coordinator />}
          <Field label={t("settings.nick")} hint={t("setup.token.nickHint")}>
            <Input value={nick} onChange={(e) => setNick(e.target.value)} placeholder="@" maxLength={33} />
          </Field>
          <div className="flex items-center justify-between gap-3 text-sm">
            <span className="min-w-0">
              <span className="block text-xs text-muted">{t("settings.coordinator")}</span>
              <span className="block truncate font-medium">{ov.coordinator_url ?? "—"}</span>
            </span>
            {!confirmLeave && (
              <Button variant="danger" className="h-8 shrink-0 px-3 text-xs" onClick={() => setConfirmLeave(true)}>
                {t("settings.leave")}
              </Button>
            )}
          </div>
          {confirmLeave && (
            <Notice
              tone="warn"
              action={
                <div className="flex shrink-0 gap-2">
                  <Button variant="ghost" className="h-8 px-2 text-xs" onClick={() => setConfirmLeave(false)}>
                    {t("common.cancel")}
                  </Button>
                  <Button variant="danger" className="h-8 px-3 text-xs" onClick={leave} loading={busy}>
                    {t("settings.leaveYes")}
                  </Button>
                </div>
              }
            >
              {t("settings.leaveConfirm")}
            </Notice>
          )}
        </Section>
      </div>

      <Section title={t("settings.general")} icon={<SlidersHorizontal size={16} />}>
        <Field label={t("settings.uploadLimit")} hint={t("settings.uploadLimitHint")}>
          <Input type="number" min={0} step={0.5} value={upMBs} onChange={(e) => setUpMBs(Number(e.target.value))} />
        </Field>
        <Field label={t("settings.language")}>
          <div className="grid grid-cols-2 gap-2">
            {(["es", "en"] as const).map((l) => (
              <button
                key={l}
                onClick={() => setLanguage(l)}
                className={`h-10 rounded-xl border text-sm font-medium ${language === l ? "border-violet-500 bg-violet-50 text-violet-700 dark:bg-violet-500/10 dark:text-violet-300" : "border-line bg-card text-muted"}`}
              >
                {l === "es" ? "Español" : "English"}
              </button>
            ))}
          </div>
        </Field>
        <More label={t("settings.advanced")}>
          <p className="text-xs text-muted">{t("settings.version", { v: ov.app_version })}</p>
        </More>
      </Section>
    </Sheet>
  );
}

function TestButton({ onClick, disabled }: { onClick: () => void; disabled?: boolean }) {
  const { t } = useTranslation();
  return (
    <Button variant="ghost" className="h-7 px-2.5 text-xs" onClick={onClick} disabled={disabled}>
      {t("settings.test")}
    </Button>
  );
}
