import { Bot, Film, KeyRound, Monitor } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import EnrollCard from "../components/EnrollCard";
import { Button, Card, Input, Label, Notice, SectionTitle, Status } from "../components/ui";
import { api, type Settings } from "../lib/api";

function Group({ icon: Icon, title, children }: { icon: typeof Bot; title: string; children: React.ReactNode }) {
  return (
    <section className="grid gap-4 lg:grid-cols-[14rem_minmax(0,1fr)]">
      <h2 className="flex items-center gap-2 self-start pt-1 text-sm font-semibold text-muted lg:sticky lg:top-4">
        <Icon size={16} /> {title}
      </h2>
      <div className="space-y-4">{children}</div>
    </section>
  );
}

export default function SettingsPage() {
  const { t } = useTranslation();
  const [s, setS] = useState<Settings | null>(null);
  const [token, setToken] = useState("");
  const [chat, setChat] = useState("");
  const [tmdbKey, setTmdbKey] = useState("");
  const [version, setVersion] = useState("");
  const [msg, setMsg] = useState<{ ok: boolean; text: string } | null>(null);
  const load = () =>
    api.settings().then((v) => {
      setS(v);
      setChat(v.telegram_chat_id ?? "");
      setVersion(v.latest_worker_version ?? "");
    });
  useEffect(() => {
    load();
  }, []);
  if (!s) return null;
  const run = async (f: () => Promise<unknown>, ok: string) => {
    setMsg(null);
    try {
      await f();
      setToken("");
      setTmdbKey("");
      await load();
      setMsg({ ok: true, text: ok });
    } catch (e) {
      setMsg({ ok: false, text: e instanceof Error ? e.message : String(e) });
    }
  };
  const notice = msg && (
    <Notice tone={msg.ok ? "good" : "bad"} onClose={() => setMsg(null)}>
      {msg.text}
    </Notice>
  );
  return (
    <div className="space-y-10">
      {notice && <div className="sticky top-2 z-20">{notice}</div>}

      <Group icon={Film} title={t("settings.groupData")}>
        <Card>
          <SectionTitle
            hint={t("settings.tmdbHelp")}
            action={
              s.tmdb_key_set ? (
                s.tmdb_error ? (
                  <Status tone={s.tmdb_error === "invalid_key" ? "bad" : "warn"}>{t(`settings.tmdbErr_${s.tmdb_error}`)}</Status>
                ) : (
                  <Status tone="good">{t("settings.tmdbStatus", { cached: s.tmdb_cached, pending: s.tmdb_pending })}</Status>
                )
              ) : (
                <Status tone="neutral">{t("settings.tmdbOff")}</Status>
              )
            }
          >
            {t("settings.tmdb")}
          </SectionTitle>
          <Label htmlFor="tmdb-key">{t("settings.tmdbKey")}</Label>
          <Input id="tmdb-key" type="password" autoComplete="off" value={tmdbKey} placeholder={s.tmdb_key_set ? t("settings.tmdbKeySet") : ""} onChange={(e) => setTmdbKey(e.target.value)} />
          <div className="mt-3 flex flex-wrap gap-2">
            <Button disabled={!tmdbKey.trim()} onClick={() => run(() => api.saveSettings({ tmdb_api_key: tmdbKey }), t("settings.saved"))}>
              {t("settings.save")}
            </Button>
            <Button variant="outline" disabled={!s.tmdb_key_set} onClick={() => run(api.tmdbTest, t("settings.tmdbTested"))}>
              {t("settings.tmdbTest")}
            </Button>
            {s.tmdb_key_set && (
              <Button variant="danger" onClick={() => run(() => api.saveSettings({ tmdb_api_key: "" }), t("settings.saved"))}>
                {t("settings.tmdbRemove")}
              </Button>
            )}
          </div>
        </Card>
      </Group>

      <Group icon={Bot} title={t("settings.groupNotify")}>
        <Card>
          <SectionTitle
            hint={t("settings.telegramHelp")}
            action={s.telegram_token_set && s.telegram_chat_id ? <Status tone="good">OK</Status> : undefined}
          >
            {t("settings.telegram")}
          </SectionTitle>
          <div className="grid gap-3 sm:grid-cols-2">
            <div>
              <Label htmlFor="tg-token">{t("settings.token")}</Label>
              <Input id="tg-token" type="password" autoComplete="off" value={token} placeholder={s.telegram_token_set ? t("settings.tokenSet") : ""} onChange={(e) => setToken(e.target.value)} />
            </div>
            <div>
              <Label htmlFor="tg-chat">{t("settings.chat")}</Label>
              <Input id="tg-chat" value={chat} onChange={(e) => setChat(e.target.value)} />
            </div>
          </div>
          <div className="mt-3 flex flex-wrap gap-2">
            <Button onClick={() => run(() => api.saveSettings({ ...(token.trim() ? { telegram_bot_token: token } : {}), telegram_chat_id: chat }), t("settings.saved"))}>
              {t("settings.save")}
            </Button>
            <Button variant="outline" disabled={!s.telegram_token_set || !s.telegram_chat_id} onClick={() => run(api.telegramTest, t("settings.tested"))}>
              {t("settings.test")}
            </Button>
            {(s.telegram_token_set || s.telegram_chat_id) && (
              <Button variant="danger" onClick={() => run(() => api.saveSettings({ telegram_bot_token: "", telegram_chat_id: "" }), t("settings.saved"))}>
                {t("settings.remove")}
              </Button>
            )}
          </div>
        </Card>
      </Group>

      <Group icon={KeyRound} title={t("settings.groupAccess")}>
        <EnrollCard title={t("settings.enroll")} hint={t("settings.enrollHelp")} />
        <Card>
          <SectionTitle hint={t("settings.communityHelp")}>{t("settings.community")}</SectionTitle>
          <label className="flex items-center gap-2 text-sm">
            <input
              type="checkbox"
              className="size-4 accent-[var(--accent)]"
              checked={s.community_visible}
              onChange={async (e) => {
                // saved at once, without reloading (keeps unsaved text in the other fields)
                const v = e.target.checked;
                setMsg(null);
                try {
                  await api.saveSettings({ community_visible: v });
                  setS({ ...s, community_visible: v });
                  setMsg({ ok: true, text: t("settings.saved") });
                } catch (err) {
                  setMsg({ ok: false, text: err instanceof Error ? err.message : String(err) });
                }
              }}
            />
            {t("settings.communityOn")}
          </label>
        </Card>
      </Group>

      <Group icon={Monitor} title={t("settings.groupApp")}>
        <Card>
          <SectionTitle hint={t("settings.versionHelp")}>{t("settings.version")}</SectionTitle>
          <div className="flex flex-wrap gap-2">
            <Input className="max-w-xs" value={version} placeholder="0.1.2" onChange={(e) => setVersion(e.target.value)} />
            <Button onClick={() => run(() => api.saveSettings({ latest_worker_version: version }), t("settings.saved"))}>{t("settings.save")}</Button>
          </div>
        </Card>
      </Group>
    </div>
  );
}
