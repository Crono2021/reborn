import { ArrowLeftRight, FileArchive, Home as HomeIcon, Settings as SettingsIcon, Users } from "lucide-react";
import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ipc, type Overview } from "./lib/ipc";
import Collab from "./pages/Collab";
import Home from "./pages/Home";
import Nzbs from "./pages/Nzbs";
import Settings from "./pages/Settings";
import Transfers from "./pages/Transfers";
import Wizard from "./pages/Wizard";

type Tab = "home" | "transfers" | "nzb" | "collab" | "settings";

export default function App() {
  const { t, i18n } = useTranslation();
  const [ov, setOv] = useState<Overview | null>(null);
  const [tab, setTab] = useState<Tab>("home");
  const [wizard, setWizard] = useState(false);
  const refresh = useCallback(async () => {
    const o = await ipc.overview();
    setOv(o);
    if (o.language && i18n.language !== o.language) i18n.changeLanguage(o.language);
    return o;
  }, [i18n]);
  useEffect(() => {
    refresh().then((o) => setWizard(!o.setup_complete));
    const i = setInterval(refresh, 2000);
    return () => clearInterval(i);
  }, [refresh]);
  if (!ov) return null;
  if (wizard) return <Wizard onDone={() => (setWizard(false), refresh())} keyring={ov.keyring_available} />;
  const tabs: { id: Tab; icon: typeof HomeIcon }[] = [
    { id: "home", icon: HomeIcon },
    { id: "transfers", icon: ArrowLeftRight },
    { id: "nzb", icon: FileArchive },
    { id: "collab", icon: Users },
    { id: "settings", icon: SettingsIcon },
  ];
  return (
    <div className="flex min-h-screen flex-col sm:flex-row">
      <nav className="flex shrink-0 gap-1 border-b border-slate-200 bg-white p-2 sm:w-48 sm:flex-col sm:border-b-0 sm:border-r dark:border-slate-800 dark:bg-slate-900">
        <div className="mb-2 hidden px-3 py-2 text-lg font-semibold sm:block">reborn</div>
        {tabs.map(({ id, icon: Icon }) => (
          <button
            key={id}
            onClick={() => setTab(id)}
            className={`flex items-center gap-2 rounded-md px-3 py-2 text-sm ${tab === id ? "bg-sky-50 text-sky-700 dark:bg-sky-900/30 dark:text-sky-300" : "text-slate-600 hover:bg-slate-100 dark:text-slate-400 dark:hover:bg-slate-800"}`}
          >
            <Icon size={18} />
            <span className="hidden sm:inline">{t(`nav.${id}`)}</span>
          </button>
        ))}
      </nav>
      <main className="min-w-0 flex-1 p-4 sm:p-6">
        {tab === "home" && <Home ov={ov} />}
        {tab === "transfers" && <Transfers />}
        {tab === "nzb" && <Nzbs />}
        {tab === "collab" && <Collab ov={ov} />}
        {tab === "settings" && <Settings onSaved={refresh} />}
      </main>
    </div>
  );
}
