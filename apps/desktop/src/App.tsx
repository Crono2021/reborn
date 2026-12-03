import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import type { FixTarget } from "./lib/errors";
import { ipc, type Overview } from "./lib/ipc";
import Dashboard from "./pages/Dashboard";
import SettingsSheet from "./pages/SettingsSheet";
import Setup from "./pages/Setup";

export default function App() {
  const { i18n } = useTranslation();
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
  if (setup)
    return (
      <Setup
        ov={ov}
        onDone={async () => {
          await refresh();
          setSetup(false);
        }}
      />
    );
  return (
    <>
      <Dashboard ov={ov} onSettings={(focus) => setSettings({ open: true, focus: focus ?? null })} />
      <SettingsSheet ov={ov} open={settings.open} focus={settings.focus} onClose={() => (setSettings({ open: false, focus: null }), refresh())} />
    </>
  );
}
