import { Button, Card, CardTitle, Input, Label } from "@reborn/ui";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, type Overview } from "../lib/ipc";

export default function Collab({ ov }: { ov: Overview }) {
  const { t } = useTranslation();
  const [url, setUrl] = useState("https://");
  const [token, setToken] = useState("");
  const [name, setName] = useState("");
  const [consent, setConsent] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const run = async (f: () => Promise<unknown>) => {
    setError(null);
    try {
      await f();
    } catch (e) {
      setError(String(e));
    }
  };
  return (
    <Card className="max-w-xl">
      <CardTitle>{t("collab.title")}</CardTitle>
      {ov.coordinator_enabled ? (
        <>
          <p className="text-sm">{t("collab.joined", { url: ov.coordinator_url })}</p>
          {ov.worker_running && <p className="mt-1 text-sm text-sky-700">{t("collab.running")}</p>}
          {ov.worker_error && <p className="mt-2 text-sm text-red-600">{ov.worker_error}</p>}
          <div className="mt-4 flex flex-wrap gap-2">
            {ov.worker_running ? (
              <Button variant="outline" onClick={() => run(ipc.workerStop)}>
                {t("collab.stop")}
              </Button>
            ) : (
              <Button onClick={() => run(ipc.workerStart)}>{t("collab.start")}</Button>
            )}
            <Button variant="destructive" onClick={() => run(ipc.leave)}>
              {t("collab.leave")}
            </Button>
          </div>
        </>
      ) : (
        <div className="space-y-3">
          <div>
            <Label>{t("collab.url")}</Label>
            <Input value={url} onChange={(e) => setUrl(e.target.value)} />
          </div>
          <div>
            <Label>{t("collab.token")}</Label>
            <Input type="password" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} />
          </div>
          <div>
            <Label>{t("collab.name")}</Label>
            <Input value={name} maxLength={64} onChange={(e) => setName(e.target.value)} />
          </div>
          <label className="flex gap-2 text-sm">
            <input type="checkbox" checked={consent} onChange={(e) => setConsent(e.target.checked)} />
            <span>{t("collab.consent")}</span>
          </label>
          <Button disabled={!consent || !token || !name || url.length < 10} onClick={() => run(() => ipc.join(url.trim(), token.trim(), name.trim(), consent))}>
            {t("collab.join")}
          </Button>
        </div>
      )}
      {error && <p className="mt-3 text-sm text-red-600">{error}</p>}
    </Card>
  );
}
