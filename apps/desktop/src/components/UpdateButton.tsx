import { ArrowDownToLine, Check, Loader2, RefreshCw } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, isWeb, openExternal, type UpdateStatus } from "../lib/ipc";

/**
 * Compact header pill for checking and applying updates in one click
 * (works identically in both Tauri desktop app and `reborn web`).
 */
export default function UpdateButton({
  status,
  version,
  onUpdated,
}: {
  status?: UpdateStatus;
  version: string;
  onUpdated: () => void;
}) {
  const { i18n } = useTranslation();
  const es = i18n.language !== "en";
  const [local, setLocal] = useState<UpdateStatus | null>(null);
  const [busy, setBusy] = useState(false);

  const st = local ?? status;
  const state = st?.state ?? "idle";
  const latest = st?.latest_version;
  const hasUpdate = state === "available" || state === "ready_to_restart";
  const pct =
    st?.total_bytes && st.total_bytes > 0
      ? Math.min(100, Math.round((st.downloaded_bytes / st.total_bytes) * 100))
      : null;

  // Clear local optimistic override once backend overview catches up.
  useEffect(() => {
    if (status && local && status.state !== "idle" && status.state !== local.state && local.state !== "restarting") {
      setLocal(null);
    }
  }, [status, local]);

  // In web mode, poll until the restarted binary comes back and reload automatically.
  useEffect(() => {
    if (!isWeb() || state !== "restarting") return;
    let cancelled = false;
    const timer = setInterval(async () => {
      try {
        const res = await fetch("/api/session", { credentials: "same-origin", cache: "no-store" });
        if (!cancelled && res.ok) {
          window.location.reload();
        }
      } catch {
        // Server is restarting; keep polling.
      }
    }, 1500);
    return () => {
      cancelled = true;
      clearInterval(timer);
    };
  }, [state]);

  async function handleClick() {
    if (busy || state === "checking" || state === "downloading" || state === "restarting") return;
    if (hasUpdate) {
      if (st && !st.can_self_update && st.release_url) {
        await openExternal(st.release_url);
        return;
      }
      setBusy(true);
      try {
        const next = await ipc.updateApply();
        setLocal(next);
      } catch {
        onUpdated();
      } finally {
        setBusy(false);
      }
      return;
    }
    setBusy(true);
    try {
      const next = await ipc.updateCheck();
      setLocal(next);
      onUpdated();
    } catch {
      onUpdated();
    } finally {
      setBusy(false);
    }
  }

  let label = `v${version}`;
  let title = es ? "Comprobar actualizaciones" : "Check for updates";
  let icon = <RefreshCw className="size-3.5" />;
  let tone = "border-line bg-field/60 text-muted hover:bg-field hover:text-ink";

  if (busy || state === "checking") {
    label = es ? "Buscando…" : "Checking…";
    icon = <Loader2 className="size-3.5 animate-spin" />;
  } else if (state === "downloading") {
    label = pct !== null ? `${es ? "Descargando" : "Downloading"} ${pct}%` : (es ? "Descargando…" : "Downloading…");
    icon = <Loader2 className="size-3.5 animate-spin" />;
    tone = "border-violet-500/40 bg-violet-500/10 text-violet-600 dark:text-violet-300";
  } else if (state === "restarting") {
    label = es ? "Reiniciando…" : "Restarting…";
    icon = <Loader2 className="size-3.5 animate-spin" />;
    tone = "border-violet-500/40 bg-violet-500/10 text-violet-600 dark:text-violet-300";
  } else if (hasUpdate) {
    label = latest
      ? `${es ? "Actualizar" : "Update"} v${latest.replace(/^v/, "")}`
      : (es ? "Actualizar" : "Update");
    title = st?.can_self_update
      ? (es ? "Descargar y aplicar actualización ahora" : "Download and apply update now")
      : (st?.cannot_update_reason ?? (es ? "Abrir página de descarga" : "Open download page"));
    icon = <ArrowDownToLine className="size-3.5" />;
    tone = "border-violet-600 bg-violet-600 text-white hover:bg-violet-500";
  } else if (state === "up_to_date") {
    label = `v${version}`;
    title = es ? "Actualizado (clic para volver a comprobar)" : "Up to date (click to recheck)";
    icon = <Check className="size-3.5 text-emerald-500" />;
  } else if (state === "error") {
    label = `v${version}`;
    title = st?.error ?? (es ? "Error al comprobar actualizaciones" : "Update check failed");
  }

  return (
    <button
      type="button"
      onClick={handleClick}
      title={title}
      disabled={busy || state === "checking" || state === "downloading" || state === "restarting"}
      className={
        "inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-xs font-medium transition-colors " +
        tone
      }
    >
      {icon}
      <span>{label}</span>
    </button>
  );
}
