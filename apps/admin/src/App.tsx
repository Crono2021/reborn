import { Button, Card, Input, Label } from "@reborn/ui";
import { Boxes, LayoutDashboard, ListTodo, LogOut, Search, Server, Settings as SettingsIcon } from "lucide-react";
import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { api } from "./lib/api";
import { toggleLanguage } from "./lib/i18n";
import Catalog from "./pages/Catalog";
import Dashboard from "./pages/Dashboard";
import Jobs from "./pages/Jobs";
import SearchPage from "./pages/Search";
import SettingsPage from "./pages/Settings";
import Workers from "./pages/Workers";

type Tab = "dashboard" | "jobs" | "workers" | "catalog" | "search" | "settings";

function Login({ onDone }: { onDone: () => void }) {
  const { t } = useTranslation();
  const [pw, setPw] = useState("");
  const [err, setErr] = useState(false);
  const [busy, setBusy] = useState(false);
  return (
    <div className="flex min-h-screen items-center justify-center p-4">
      <Card className="w-full max-w-sm">
        <h1 className="mb-4 text-lg font-semibold">reborn · {t("login.heading")}</h1>
        <form
          onSubmit={async (e) => {
            e.preventDefault();
            setBusy(true);
            setErr(false);
            try {
              await api.login(pw);
              setPw("");
              onDone();
            } catch {
              setErr(true);
            } finally {
              setBusy(false);
            }
          }}
        >
          <Label htmlFor="pw">{t("login.password")}</Label>
          <Input id="pw" type="password" autoComplete="current-password" value={pw} onChange={(e) => setPw(e.target.value)} autoFocus />
          {err && <p className="mt-2 text-sm text-red-600">{t("login.failed")}</p>}
          <Button className="mt-4 w-full" disabled={busy || !pw}>
            {t("login.submit")}
          </Button>
        </form>
        <button className="mt-4 text-xs text-slate-500 underline" onClick={toggleLanguage}>
          {t("common.lang")}
        </button>
      </Card>
    </div>
  );
}

export default function App() {
  const { t } = useTranslation();
  const [authed, setAuthed] = useState<boolean | null>(null);
  const [tab, setTab] = useState<Tab>("dashboard");
  useEffect(() => {
    api.restore().then(setAuthed);
  }, []);
  if (authed === null) return null;
  if (!authed) return <Login onDone={() => setAuthed(true)} />;
  const tabs: { id: Tab; icon: typeof Server }[] = [
    { id: "dashboard", icon: LayoutDashboard },
    { id: "jobs", icon: ListTodo },
    { id: "workers", icon: Server },
    { id: "catalog", icon: Boxes },
    { id: "search", icon: Search },
    { id: "settings", icon: SettingsIcon },
  ];
  return (
    <div className="mx-auto max-w-6xl p-3 sm:p-6">
      <header className="mb-4 flex flex-wrap items-center gap-2">
        <h1 className="mr-auto text-lg font-semibold">reborn · {t("title")}</h1>
        <Button variant="ghost" size="sm" onClick={toggleLanguage}>
          {t("common.lang")}
        </Button>
        <Button
          variant="outline"
          size="sm"
          onClick={async () => {
            await api.logout();
            setAuthed(false);
          }}
        >
          <LogOut size={16} /> {t("nav.logout")}
        </Button>
      </header>
      <nav className="mb-4 flex gap-1 overflow-x-auto rounded-lg bg-slate-100 p-1 dark:bg-slate-900">
        {tabs.map(({ id, icon: Icon }) => (
          <button
            key={id}
            onClick={() => setTab(id)}
            className={`flex shrink-0 items-center gap-2 rounded-md px-3 py-2 text-sm ${tab === id ? "bg-white shadow dark:bg-slate-800" : "text-slate-600 dark:text-slate-400"}`}
          >
            <Icon size={16} /> {t(`nav.${id}`)}
          </button>
        ))}
      </nav>
      {tab === "dashboard" && <Dashboard />}
      {tab === "jobs" && <Jobs />}
      {tab === "workers" && <Workers />}
      {tab === "catalog" && <Catalog />}
      {tab === "search" && <SearchPage />}
      {tab === "settings" && <SettingsPage />}
    </div>
  );
}
