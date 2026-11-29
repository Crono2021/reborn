import { Button, Card, CardTitle, formatBytes } from "@reborn/ui";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, type NzbEntry } from "../lib/ipc";

export default function Nzbs() {
  const { t, i18n } = useTranslation();
  const [list, setList] = useState<NzbEntry[]>([]);
  const [dir, setDir] = useState("");
  useEffect(() => {
    ipc.listNzbs().then(setList);
    ipc.outputDir().then(setDir);
  }, []);
  return (
    <Card>
      <div className="mb-3 flex items-center gap-2">
        <CardTitle className="mb-0 mr-auto">{t("nzb.title")}</CardTitle>
        {list[0] && (
          <Button size="sm" variant="outline" onClick={() => revealItemInDir(list[0].path)}>
            {t("nzb.open")}
          </Button>
        )}
      </div>
      <p className="mb-3 truncate font-mono text-xs text-slate-500">{dir}</p>
      {list.length === 0 && <p className="text-sm text-slate-500">{t("nzb.empty")}</p>}
      {list.map((n) => (
        <div key={n.path} className="flex flex-wrap items-center gap-2 border-t border-slate-100 py-2 text-sm dark:border-slate-800">
          <span className="min-w-0 flex-1 truncate">{n.name}</span>
          <span className="text-slate-500">{formatBytes(n.size)}</span>
          <span className="text-slate-500">{new Date(n.modified * 1000).toLocaleString(i18n.language)}</span>
          {n.has_manifest && <span className="text-xs text-amber-700" title={t("nzb.private")}>{t("nzb.manifest")}</span>}
        </div>
      ))}
    </Card>
  );
}
