// First run: source account → destination account → uploader token.
import { Check, CloudDownload, Server, UploadCloud } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import EnvSecretHelp from "../components/EnvSecretHelp";
import { UsenetForm, draftFrom, draftMissing, profileFrom, type UsenetDraft } from "../components/UsenetForm";
import { Button, Choice, Field, Input, Logo, More, Notice, PasswordInput } from "../components/ui";
import { explain } from "../lib/errors";
import { ipc, isWeb, normalizeNick, PROFILE, type Overview, type SourceKind, type WorkerConfig } from "../lib/ipc";

type Step = 0 | 1 | 2;

export default function Setup({ ov, onDone, onRecheck }: { ov: Overview; onDone: () => void; onRecheck: () => Promise<unknown> }) {
  const { t } = useTranslation();
  const [cfg, setCfg] = useState<WorkerConfig | null>(null);
  const [step, setStep] = useState<Step>(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<{ key: string; raw: string } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);

  const [source, setSource] = useState<SourceKind>("alldebrid");
  const [apiKey, setApiKey] = useState("");
  const [src, setSrc] = useState<UsenetDraft>(draftFrom());
  const [same, setSame] = useState(false);
  const [dst, setDst] = useState<UsenetDraft>(draftFrom());
  const [token, setToken] = useState("");
  const [nick, setNick] = useState("");
  const [consent, setConsent] = useState(false);
  const [url, setUrl] = useState(ov.coordinator_url ?? ov.default_coordinator_url ?? "https://");
  const headless = isWeb() && !ov.keyring_available;

  useEffect(() => {
    ipc.getConfig().then((c) => {
      setCfg(c);
      const find = (n: string | null | undefined) => c.usenet_profiles.find((p) => p.name === n) ?? null;
      const dest = find(c.active_usenet_profile);
      const srcP = find(c.source_usenet_profile);
      if (c.source) setSource(c.source);
      if (srcP) setSrc(draftFrom(srcP));
      if (dest) setDst(draftFrom(dest));
      if (c.source === "usenet" && !c.source_usenet_profile && dest) {
        setSame(true);
        setSrc(draftFrom(dest));
      }
      setNick(c.nick ?? "");
      // Resume where the user left off.
      if (ov.source_configured) setStep(ov.destination_configured ? 2 : 1);
    });
  }, [ov.source_configured, ov.destination_configured]);

  if (!cfg) return null;

  const fail = (e: unknown, side?: "source" | "destination" | "coordinator") => setError({ key: explain(e, side).key, raw: String(e) });

  const saveSecret = async (kind: "alldebrid" | "usenet", value: string, profile?: string) => {
    if (headless) return;
    try {
      await ipc.setSecret(kind, value, profile);
    } catch (e) {
      if (String(e) !== "no_keyring") throw e;
      setNotice("noKeyring");
    }
  };

  async function submitSource() {
    setError(null);
    setBusy(true);
    try {
      let next: WorkerConfig = { ...cfg!, source };
      if (source === "alldebrid") {
        await ipc.saveConfig(next);
        if (apiKey.trim()) await saveSecret("alldebrid", apiKey);
        await ipc.checkAlldebrid();
      } else {
        const previous = cfg!.usenet_profiles.find((p) => p.name === PROFILE.source);
        const profile = profileFrom(PROFILE.source, src, previous);
        next = {
          ...next,
          usenet_profiles: [...cfg!.usenet_profiles.filter((p) => p.name !== PROFILE.source), profile],
          source_usenet_profile: PROFILE.source,
        };
        await ipc.saveConfig(next);
        if (src.pass) await saveSecret("usenet", src.pass, PROFILE.source);
        await ipc.checkUsenet("source");
      }
      setCfg(next);
      setStep(1);
    } catch (e) {
      fail(e, "source");
    } finally {
      setBusy(false);
    }
  }

  async function submitDestination() {
    setError(null);
    setBusy(true);
    try {
      let next: WorkerConfig;
      if (source === "usenet" && same) {
        // One account for both sides: it becomes the publishing profile and
        // the source falls back to it.
        const previous = cfg!.usenet_profiles.find((p) => p.name === PROFILE.source);
        const profile = profileFrom(PROFILE.source, { ...src, group: dst.group, segmentKb: dst.segmentKb }, previous);
        next = {
          ...cfg!,
          usenet_profiles: [...cfg!.usenet_profiles.filter((p) => p.name !== PROFILE.source && p.name !== PROFILE.destination), profile],
          active_usenet_profile: PROFILE.source,
          source_usenet_profile: null,
        };
        await ipc.saveConfig(next);
      } else {
        const previous = cfg!.usenet_profiles.find((p) => p.name === PROFILE.destination);
        const profile = profileFrom(PROFILE.destination, dst, previous);
        next = {
          ...cfg!,
          usenet_profiles: [...cfg!.usenet_profiles.filter((p) => p.name !== PROFILE.destination), profile],
          active_usenet_profile: PROFILE.destination,
        };
        await ipc.saveConfig(next);
        if (dst.pass) await saveSecret("usenet", dst.pass, PROFILE.destination);
      }
      const check = await ipc.checkUsenet("destination");
      setCfg(next);
      if (check.posting_allowed === false) {
        setError({ key: "cannotPost", raw: "" });
        return;
      }
      setStep(2);
    } catch (e) {
      fail(e, "destination");
    } finally {
      setBusy(false);
    }
  }

  async function submitToken() {
    setError(null);
    const n = normalizeNick(nick);
    if (n === undefined) return setError({ key: "nick", raw: "" });
    setBusy(true);
    try {
      const next = { ...cfg!, nick: n };
      await ipc.saveConfig(next);
      await ipc.join(url.trim(), headless ? "" : token.trim(), n ?? "reborn", consent);
      onDone();
    } catch (e) {
      fail(e, "coordinator");
    } finally {
      setBusy(false);
    }
  }

  // A password already in the keyring does not have to be typed again.
  const passKept = (name: string) =>
    cfg.usenet_profiles.some((p) => p.name === name) &&
    (name === PROFILE.source ? ov.source_configured || step > 0 : ov.destination_configured);
  const canContinue =
    step === 0
      ? source === "alldebrid"
        ? headless || !!apiKey.trim() || ov.alldebrid_configured
        : !!src.host.trim() && !!src.user.trim() && (headless || !draftMissing(src, passKept(PROFILE.source)))
      : step === 1
        ? source === "usenet" && same
          ? true
          : !!dst.host.trim() && !!dst.user.trim() && (headless || !draftMissing(dst, passKept(PROFILE.destination)))
        : (headless || !!token.trim()) && consent && url.trim().startsWith("http");

  const steps = [t("setup.steps.source"), t("setup.steps.destination"), t("setup.steps.token")];

  return (
    <div className="flex min-h-screen flex-col items-center px-4 py-8 sm:py-12">
      <div className="w-full max-w-xl">
        <div className="mb-8 flex flex-col items-center text-center">
          <Logo size={40} />
          <h1 className="mt-5 text-2xl font-semibold tracking-tight">{t("setup.welcome")}</h1>
          <p className="mt-1.5 text-sm text-muted">{t("setup.welcomeText")}</p>
        </div>

        <ol className="mb-6 flex items-center justify-center gap-2">
          {steps.map((label, i) => (
            <li key={label} className="flex items-center gap-2">
              <span
                className={`flex h-7 items-center gap-1.5 rounded-full px-3 text-xs font-medium transition-colors ${
                  i === step ? "bg-violet-600 text-white" : i < step ? "bg-violet-100 text-violet-700 dark:bg-violet-500/15 dark:text-violet-300" : "bg-card text-muted ring-1 ring-line"
                }`}
              >
                {i < step ? <Check size={13} /> : <span className="tabular-nums">{i + 1}</span>}
                {label}
              </span>
              {i < steps.length - 1 && <span className="h-px w-5 bg-line" />}
            </li>
          ))}
        </ol>

        <div key={step} className="fade-in rounded-3xl border border-line bg-card p-6 shadow-card sm:p-7">
          {step === 0 && (
            <div className="space-y-5">
              <Header title={t("setup.source.title")} text={t("setup.source.text")} />
              <div className="grid gap-3 sm:grid-cols-2">
                <Choice selected={source === "alldebrid"} onClick={() => setSource("alldebrid")} icon={<CloudDownload size={18} />} title={t("setup.source.alldebrid")} text={t("setup.source.alldebridText")} />
                <Choice selected={source === "usenet"} onClick={() => setSource("usenet")} icon={<Server size={18} />} title={t("setup.source.usenet")} text={t("setup.source.usenetText")} />
              </div>
              {source === "alldebrid" ? (
                headless ? <EnvSecretHelp name="REBORN_ALLDEBRID_API_KEY_FILE" onRecheck={onRecheck} /> :
                  <Field label={t("setup.source.apikey")} hint={t("setup.source.apikeyHint")}>
                    <PasswordInput value={apiKey} onChange={(e) => setApiKey(e.target.value)} placeholder={ov.alldebrid_configured ? t("settings.apikeyKept") : ""} autoFocus />
                  </Field>
              ) : (
                <><UsenetForm value={src} onChange={setSrc} passKept={passKept(PROFILE.source)} hidePassword={headless} />
                  {headless && <EnvSecretHelp name="REBORN_USENET_ORIGEN_PASSWORD_FILE" onRecheck={onRecheck} />}</>
              )}
            </div>
          )}

          {step === 1 && (
            <div className="space-y-5">
              <Header title={t("setup.destination.title")} text={t("setup.destination.text")} />
              <div className="grid gap-3 sm:grid-cols-2">
                <Choice selected icon={<UploadCloud size={18} />} title={t("setup.source.usenet")} text={t("setup.destination.usenetText")} />
              </div>
              {source === "usenet" && (
                <label className="flex cursor-pointer items-start gap-3 rounded-xl border border-line p-3.5">
                  <input type="checkbox" checked={same} onChange={(e) => setSame(e.target.checked)} className="mt-0.5 h-4 w-4 accent-violet-600" />
                  <span>
                    <span className="block text-sm font-medium">{t("setup.destination.same")}</span>
                    <span className="block text-xs text-muted">{t("setup.destination.sameHint")}</span>
                  </span>
                </label>
              )}
              {source === "usenet" && same ? (
                <More label={t("usenet.more")}>
                  <Field label={t("usenet.group")}>
                    <Input value={dst.group} onChange={(e) => setDst({ ...dst, group: e.target.value })} spellCheck={false} />
                  </Field>
                </More>
              ) : (
                <><UsenetForm value={dst} onChange={setDst} passKept={passKept(PROFILE.destination)} showGroup hidePassword={headless} />
                  {headless && <EnvSecretHelp name={`REBORN_USENET_DESTINO_PASSWORD_FILE`} onRecheck={onRecheck} />}</>
              )}
            </div>
          )}

          {step === 2 && (
            <div className="space-y-5">
              <Header title={t("setup.token.title")} text={t("setup.token.text")} />
              {headless ? <EnvSecretHelp name="REBORN_COORDINATOR_TOKEN_FILE" onRecheck={onRecheck} coordinator /> :
                <Field label={t("setup.token.token")}><PasswordInput value={token} onChange={(e) => setToken(e.target.value)} autoFocus /></Field>}
              <Field label={t("setup.token.nick")} hint={t("setup.token.nickHint")}>
                <Input value={nick} onChange={(e) => setNick(e.target.value)} placeholder="@" maxLength={33} autoCapitalize="off" spellCheck={false} />
              </Field>
              <label className="flex cursor-pointer items-start gap-3 text-sm">
                <input type="checkbox" checked={consent} onChange={(e) => setConsent(e.target.checked)} className="mt-0.5 h-4 w-4 accent-violet-600" />
                <span className="text-muted">{t("setup.token.consent")}</span>
              </label>
              <More label={t("setup.token.advanced")} defaultOpen={!ov.default_coordinator_url && !ov.coordinator_url}>
                <Field label={t("setup.token.coordinator")}>
                  <Input value={url} onChange={(e) => setUrl(e.target.value)} spellCheck={false} autoCapitalize="off" />
                </Field>
              </More>
            </div>
          )}

          {notice && (
            <div className="mt-5">
              <Notice tone="warn">{t(`err.${notice}`)}</Notice>
            </div>
          )}
          {error && (
            <div className="mt-5">
              <Notice tone="bad">
                <p>{t(`err.${error.key}`)}</p>
                {error.key === "generic" && error.raw && <p className="mt-1 font-mono text-[11px] opacity-70">{error.raw}</p>}
              </Notice>
            </div>
          )}

          <div className="mt-7 flex items-center justify-between gap-3">
            {step > 0 ? (
              <Button variant="ghost" onClick={() => (setError(null), setStep((step - 1) as Step))} disabled={busy}>
                {t("setup.back")}
              </Button>
            ) : (
              <span />
            )}
            <Button
              onClick={step === 0 ? submitSource : step === 1 ? submitDestination : submitToken}
              disabled={!canContinue}
              loading={busy}
              className="min-w-36"
            >
              {busy ? t("setup.checking") : step === 2 ? t("setup.start") : t("setup.next")}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}

function Header({ title, text }: { title: string; text: string }) {
  return (
    <div>
      <h2 className="text-lg font-semibold tracking-tight">{title}</h2>
      <p className="mt-0.5 text-sm text-muted">{text}</p>
    </div>
  );
}
