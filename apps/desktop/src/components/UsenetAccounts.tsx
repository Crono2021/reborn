// Up to five Usenet accounts, each for downloading, uploading or both.
// Every upload account posts at once; a download account (optional) is used
// for NZB sources and to check that uploads arrived whole.
import { ArrowDown, ArrowDownUp, ArrowUp, ChevronDown, Plus, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";
import { MAX_USENET_ACCOUNTS, PROFILE, roleDownloads, roleUploads, type UsenetProfile, type UsenetRole, type WorkerConfig } from "../lib/ipc";
import { Button, Notice } from "./ui";
import { draftFrom, draftMissing, profileFrom, UsenetForm, type UsenetDraft } from "./UsenetForm";

export interface AccountDraft {
  name: string;
  role: UsenetRole;
  draft: UsenetDraft;
  /** A password is already stored for this account. */
  kept: boolean;
  open: boolean;
}

/** Same inference as the backend (`WorkerConfig::role_of`) for old configs:
 * the publishing account only uploads, a separate source account downloads. */
function roleOf(c: WorkerConfig, p: UsenetProfile): UsenetRole | null {
  if (p.role) return p.role;
  if (p.name === c.active_usenet_profile) return "upload";
  return p.name === c.source_usenet_profile ? "download" : null;
}

export function accountsFrom(c: WorkerConfig): AccountDraft[] {
  const list = c.usenet_profiles
    .map((p) => ({ p, role: roleOf(c, p) }))
    .filter((x): x is { p: UsenetProfile; role: UsenetRole } => x.role !== null)
    .map(({ p, role }) => ({ name: p.name, role, draft: draftFrom(p), kept: true, open: false }));
  return list.length ? list : [{ name: PROFILE.destination, role: "upload", draft: draftFrom(), kept: false, open: true }];
}

function freeName(list: AccountDraft[]): string {
  for (let i = list.length + 1; ; i++) {
    const n = `cuenta-${i}`;
    if (!list.some((a) => a.name === n)) return n;
  }
}

/** Profiles plus the preferred upload/download account for the config. */
export function profilesFrom(list: AccountDraft[], previous: UsenetProfile[]) {
  const profiles = list.map((a) => ({
    ...profileFrom(a.name, a.draft, previous.find((p) => p.name === a.name)),
    role: a.role,
  }));
  return {
    profiles,
    active: list.find((a) => roleUploads(a.role))?.name ?? null,
    source: list.find((a) => roleDownloads(a.role))?.name ?? null,
  };
}

/** First problem that blocks saving, as an i18n key. */
export function accountsProblem(list: AccountDraft[]): string | null {
  if (!list.some((a) => roleUploads(a.role))) return "accounts.needUpload";
  if (list.some((a) => draftMissing(a.draft, a.kept))) return "accounts.incomplete";
  return null;
}

const roles: { role: UsenetRole; icon: typeof ArrowUp }[] = [
  { role: "download", icon: ArrowDown },
  { role: "upload", icon: ArrowUp },
  { role: "both", icon: ArrowDownUp },
];

export function UsenetAccounts({
  value,
  onChange,
  onTest,
  busy,
}: {
  value: AccountDraft[];
  onChange: (v: AccountDraft[]) => void;
  onTest: (a: AccountDraft) => void;
  busy?: boolean;
}) {
  const { t } = useTranslation();
  const set = (i: number, p: Partial<AccountDraft>) => onChange(value.map((a, j) => (j === i ? { ...a, ...p } : a)));
  const downloads = value.filter((a) => roleDownloads(a.role));
  const uploads = value.filter((a) => roleUploads(a.role));
  const separate = downloads.find((d) => !uploads.some((u) => u.draft.host.trim().toLowerCase() === d.draft.host.trim().toLowerCase() && u.draft.port === d.draft.port && u.draft.user.trim() === d.draft.user.trim()));
  return (
    <div className="space-y-3">
      {value.map((a, i) => {
        const missing = draftMissing(a.draft, a.kept);
        return (
          <div key={a.name} className="rounded-xl border border-line bg-field/40">
            <div className="flex flex-wrap items-center gap-2 p-3">
              <button type="button" onClick={() => set(i, { open: !a.open })} className="flex min-w-0 flex-1 items-center gap-2 text-left">
                <ChevronDown size={15} className={`shrink-0 text-muted transition-transform ${a.open ? "rotate-180" : ""}`} />
                <span className="min-w-0">
                  <span className="block truncate text-sm font-medium">{a.draft.host.trim() || t("accounts.unnamed", { n: i + 1 })}</span>
                  <span className={`block text-xs ${missing ? "text-amber-600 dark:text-amber-400" : "text-muted"}`}>
                    {missing ? t("accounts.missing") : t("accounts.summary", { user: a.draft.user, n: Math.max(1, Math.floor((a.draft.conns * a.draft.percent) / 100)) })}
                  </span>
                </span>
              </button>
              <div role="radiogroup" aria-label={t("accounts.role")} className="flex shrink-0 rounded-lg border border-line bg-card p-0.5">
                {roles.map(({ role, icon: Icon }) => (
                  <button
                    key={role}
                    type="button"
                    role="radio"
                    aria-checked={a.role === role}
                    title={t(`accounts.roleHint.${role}`)}
                    onClick={() => set(i, { role })}
                    className={`flex h-7 items-center gap-1 rounded-md px-2 text-xs font-medium ${a.role === role ? "bg-violet-600 text-white" : "text-muted hover:text-ink"}`}
                  >
                    <Icon size={12} />
                    {t(`accounts.roles.${role}`)}
                  </button>
                ))}
              </div>
            </div>
            {a.open && (
              <div className="fade-in space-y-3 border-t border-line p-3">
                <UsenetForm value={a.draft} onChange={(draft) => set(i, { draft })} passKept={a.kept} showGroup={roleUploads(a.role)} />
                <div className="flex justify-end gap-2">
                  {value.length > 1 && (
                    <Button variant="danger" className="h-8 px-3 text-xs" icon={<Trash2 size={13} />} onClick={() => onChange(value.filter((_, j) => j !== i))}>
                      {t("accounts.remove")}
                    </Button>
                  )}
                  <Button variant="secondary" className="h-8 px-3 text-xs" disabled={busy || missing} onClick={() => onTest(a)}>
                    {t("settings.test")}
                  </Button>
                </div>
              </div>
            )}
          </div>
        );
      })}
      <div className="flex items-center justify-between gap-2">
        <span className="text-xs text-muted">{t("accounts.count", { n: value.length, max: MAX_USENET_ACCOUNTS })}</span>
        <Button
          variant="secondary"
          className="h-8 px-3 text-xs"
          icon={<Plus size={14} />}
          disabled={value.length >= MAX_USENET_ACCOUNTS}
          onClick={() => onChange([...value.map((a) => ({ ...a, open: false })), { name: freeName(value), role: "download", draft: draftFrom(), kept: false, open: true }])}
        >
          {t("accounts.add")}
        </Button>
      </div>
      {!uploads.length ? (
        <Notice tone="bad">{t("accounts.needUpload")}</Notice>
      ) : !downloads.length ? (
        <Notice tone="info">{t("accounts.checkOff")}</Notice>
      ) : separate ? (
        <Notice tone="good">{t("accounts.checkBackground", { host: separate.draft.host || "—" })}</Notice>
      ) : (
        <Notice tone="info">{t("accounts.checkEnd")}</Notice>
      )}
    </div>
  );
}
