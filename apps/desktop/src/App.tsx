import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { FixTarget } from "./lib/errors";
import { ipc, type Overview } from "./lib/ipc";
import Dashboard from "./pages/Dashboard";
import MediaRenamer from "./pages/MediaRenamer";
import SettingsSheet from "./pages/SettingsSheet";
import Setup from "./pages/Setup";

type Tab = "collaborate" | "renamer";

/** Top tab bar: the collaboration flow and the independent media renamer. */
function Tabs({ tab, onTab }: { tab: Tab; onTab: (t: Tab) => void }) {
  const { t } = useTranslation();
  return (
    <nav className="sticky top-0 z-30 border-b border-line bg-card/90 backdrop-blur">
      <div className="mx-auto flex w-full max-w-6xl gap-1 px-4 py-1.5 sm:px-6" role="tablist">
        {(["collaborate", "renamer"] as const).map((k) => (
          <button
            key={k}
            type="button"
            role="tab"
            aria-selected={tab === k}
            onClick={() => onTab(k)}
            className={
              "rounded-lg px-3 py-1.5 text-[13px] font-medium transition-colors " +
              (tab === k ? "bg-violet-600 text-white" : "text-muted hover:bg-field hover:text-ink")
            }
          >
            {t(`renamer.tabs.${k}`)}
          </button>
        ))}
      </div>
    </nav>
  );
}

export default function App() {
  const { i18n } = useTranslation();
  const [tab, setTab] = useState<Tab>("collaborate");
  const [ov, setOv] = useState<Overview | null>(null);
  const [setup, setSetup] = useState(false);
  const [settings, setSettings] = useState<{ open: boolean; focus: FixTarget }>({ open: false, focus: null });
  const refresh = useCallback(async () => {
    const o = await ipc.overview();
    setOv(o);
    if (o.language && i18n.language !== o.language) i18n.changeLanguage(o.language);
    return o;
  }, [i18n]);
  useEffect(() => {
    refresh().then((o) => setSetup(!o.setup_complete));
    const i = setInterval(refresh, 2000);
    return () => clearInterval(i);
  }, [refresh]);
  // Leaving the coordinator (from the settings) brings the setup back.
  useEffect(() => {
    if (ov && !ov.coordinator_joined && !setup) {
      setSettings({ open: false, focus: null });
      setSetup(true);
    }
  }, [ov, setup]);
  if (!ov) return null;
  let body;
  if (tab === "renamer") body = <MediaRenamer />;
  else if (setup)
    body = (
      <Setup
        ov={ov}
        onDone={async () => {
          await refresh();
          setSetup(false);
        }}
      />
    );
  else
    body = (
      <>
        <Dashboard ov={ov} onSettings={(focus) => setSettings({ open: true, focus: focus ?? null })} />
        <SettingsSheet ov={ov} open={settings.open} focus={settings.focus} onClose={() => (setSettings({ open: false, focus: null }), refresh())} />
      </>
    );
  return (
    <>
      <Tabs tab={tab} onTab={setTab} />
      {body}
    </>
  );
}
