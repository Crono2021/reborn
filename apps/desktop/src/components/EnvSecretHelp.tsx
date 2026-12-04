import { useState } from "react";
import { useTranslation } from "react-i18next";
import { Button, Notice } from "./ui";

export default function EnvSecretHelp({ name, onRecheck, coordinator = false }: {
  name: string;
  onRecheck: () => Promise<unknown>;
  coordinator?: boolean;
}) {
  const { t } = useTranslation();
  const [status, setStatus] = useState<"checking" | "checked" | "failed" | null>(null);
  async function recheck() {
    setStatus("checking");
    try {
      await onRecheck();
      setStatus("checked");
    } catch {
      setStatus("failed");
    }
  }

  return (
    <Notice tone="info" action={<Button variant="secondary" className="h-8 shrink-0 px-3 text-xs" loading={status === "checking"} onClick={recheck}>{t("web.recheck")}</Button>}>
      <p>{t(coordinator ? "web.coordinatorFile" : "web.secretFile")}</p>
      <p className="mt-1 break-all font-mono text-[11px]">{name}</p>
      {status && status !== "checking" && <p role="status" className="mt-1 text-xs">{t(`web.${status}`)}</p>}
    </Notice>
  );
}
