import { Button, Card, CardTitle, Input, Label } from "@reborn/ui";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type Settings } from "../lib/api";

export default function SettingsPage() {
  const { t } = useTranslation();
  const [s, setS] = useState<Settings | null>(null);
  const [token, setToken] = useState("");
  const [chat, setChat] = useState("");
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
      await load();
      setMsg({ ok: true, text: ok });
    } catch (e) {
      setMsg({ ok: false, text: e instanceof Error ? e.message : String(e) });
    }
  };
  const save = () =>
    run(
      () => api.saveSettings({ ...(token.trim() ? { telegram_bot_token: token } : {}), telegram_chat_id: chat, latest_worker_version: version }),
      t("settings.saved"),
    );
  return (
    <div className="space-y-4">
      <Card>
        <CardTitle>{t("settings.telegram")}</CardTitle>
        <p className="mb-3 text-sm text-slate-500">{t("settings.telegramHelp")}</p>
        <div className="grid gap-3 sm:grid-cols-2">
          <div>
            <Label>{t("settings.token")}</Label>
            <Input type="password" autoComplete="off" value={token} placeholder={s.telegram_token_set ? t("settings.tokenSet") : ""} onChange={(e) => setToken(e.target.value)} />
          </div>
          <div>
            <Label>{t("settings.chat")}</Label>
            <Input value={chat} onChange={(e) => setChat(e.target.value)} />
          </div>
        </div>
        <div className="mt-3 flex flex-wrap gap-2">
          <Button variant="outline" disabled={!s.telegram_token_set || !s.telegram_chat_id} onClick={() => run(api.telegramTest, t("settings.tested"))}>
            {t("settings.test")}
          </Button>
          {(s.telegram_token_set || s.telegram_chat_id) && (
            <Button variant="ghost" onClick={() => run(() => api.saveSettings({ telegram_bot_token: "", telegram_chat_id: "" }), t("settings.saved"))}>
              {t("settings.remove")}
            </Button>
          )}
        </div>
      </Card>
      <Card>
        <CardTitle>{t("settings.community")}</CardTitle>
        <p className="mb-3 text-sm text-slate-500">{t("settings.communityHelp")}</p>
        <label className="flex items-center gap-2 text-sm">
          <input
            type="checkbox"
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
      <Card>
        <CardTitle>{t("settings.version")}</CardTitle>
        <p className="mb-3 text-sm text-slate-500">{t("settings.versionHelp")}</p>
        <Input className="max-w-xs" value={version} placeholder="0.1.2" onChange={(e) => setVersion(e.target.value)} />
      </Card>
      <div className="flex items-center gap-3">
        <Button onClick={save}>{t("settings.save")}</Button>
        {msg && <span className={`text-sm ${msg.ok ? "text-green-600" : "text-red-600"}`}>{msg.text}</span>}
      </div>
    </div>
  );
}
