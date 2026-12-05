// Usenet account form shared by the setup and the settings.
import { useTranslation } from "react-i18next";
import { DEFAULT_GROUP, DEFAULT_PERCENT, DEFAULT_SEGMENT, effectiveConnections, type UsenetProfile } from "../lib/ipc";
import { Field, Input, More, PasswordInput, Switch } from "./ui";

export interface UsenetDraft {
  host: string;
  port: number;
  tls: boolean;
  user: string;
  pass: string;
  conns: number;
  percent: number;
  group: string;
  segmentKb: number;
}

export function draftFrom(p?: UsenetProfile | null): UsenetDraft {
  return {
    host: p?.host ?? "",
    port: p?.port ?? 563,
    tls: p?.tls ?? true,
    user: p?.username ?? "",
    pass: "",
    conns: p?.max_connections ?? 20,
    percent: p?.usage_percent ?? DEFAULT_PERCENT,
    group: p?.newsgroups?.[0] ?? DEFAULT_GROUP,
    segmentKb: Math.round((p?.segment_size ?? DEFAULT_SEGMENT) / 1024),
  };
}

export function profileFrom(name: string, d: UsenetDraft, previous?: UsenetProfile | null): UsenetProfile {
  return {
    ...(previous ?? {}),
    name,
    host: d.host.trim(),
    port: d.port || 563,
    tls: d.tls,
    username: d.user.trim() || null,
    max_connections: Math.max(1, Math.min(100, Math.round(d.conns || 1))),
    usage_percent: Math.max(1, Math.min(100, Math.round(d.percent || DEFAULT_PERCENT))),
    newsgroups: [d.group.trim() || DEFAULT_GROUP],
    segment_size: Math.max(1, Math.round(d.segmentKb || 700)) * 1024,
    ca_pem: previous?.ca_pem ?? null,
  };
}

export function draftMissing(d: UsenetDraft, passKept: boolean): boolean {
  return !d.host.trim() || !d.user.trim() || (!d.pass && !passKept);
}

export function UsenetForm({
  value,
  onChange,
  passKept = false,
  showGroup = false,
  showConnections = true,
  hidePassword = false,
  connectionLimit = Infinity,
}: {
  value: UsenetDraft;
  onChange: (d: UsenetDraft) => void;
  passKept?: boolean;
  showGroup?: boolean;
  showConnections?: boolean;
  hidePassword?: boolean;
  connectionLimit?: number;
}) {
  const { t } = useTranslation();
  const set = (p: Partial<UsenetDraft>) => onChange({ ...value, ...p });
  const effective = Math.min(connectionLimit, effectiveConnections(value.conns, value.percent));
  return (
    <div className="@container space-y-4">
      <Field label={t("usenet.host")}>
        <Input value={value.host} onChange={(e) => set({ host: e.target.value })} placeholder={t("usenet.hostPh")} autoCapitalize="off" spellCheck={false} />
      </Field>
      <div className={`grid gap-4 ${hidePassword ? "" : "@md:grid-cols-2"}`}>
        <Field label={t("usenet.user")}>
          <Input value={value.user} onChange={(e) => set({ user: e.target.value })} autoCapitalize="off" autoComplete="off" spellCheck={false} />
        </Field>
        {!hidePassword && <Field label={t("usenet.pass")}>
          <PasswordInput value={value.pass} onChange={(e) => set({ pass: e.target.value })} placeholder={passKept ? t("usenet.passKept") : ""} />
        </Field>}
      </div>
      {showConnections && (
        <div className="@container rounded-xl border border-line bg-field/60 p-4">
          <div className="grid items-end gap-4 @lg:grid-cols-[11rem_1fr]">
            <Field label={t("usenet.accountConns")}>
              <Input type="number" min={1} max={100} value={value.conns} onChange={(e) => set({ conns: Number(e.target.value) })} />
            </Field>
            <div className="space-y-1.5">
              <div className="flex items-baseline justify-between text-[13px]">
                <span className="font-medium">
                  {t("usenet.usage")} <span className="tabular-nums">{value.percent}%</span>
                </span>
                <span className="rounded-full bg-violet-100 px-2 py-0.5 text-xs font-semibold text-violet-700 tabular-nums dark:bg-violet-500/15 dark:text-violet-300">
                  = {t("usenet.usageResult", { n: effective })}
                </span>
              </div>
              <input
                type="range"
                min={10}
                max={100}
                step={5}
                value={value.percent}
                onChange={(e) => set({ percent: Number(e.target.value) })}
                className="h-10 w-full"
                aria-label={t("usenet.usage")}
              />
            </div>
          </div>
          <p className="mt-2 text-xs text-muted">{t("usenet.usageHint")}</p>
        </div>
      )}
      <More label={t("usenet.more")}>
        <div className="grid gap-4 sm:grid-cols-[8rem_1fr]">
          <Field label={t("usenet.port")}>
            <Input type="number" min={1} max={65535} value={value.port} onChange={(e) => set({ port: Number(e.target.value) })} />
          </Field>
          <div className="pt-6">
            <Switch checked={value.tls} onChange={(tls) => set({ tls, port: tls ? (value.port === 119 ? 563 : value.port) : value.port === 563 ? 119 : value.port })} label={t("usenet.tls")} hint={t("usenet.tlsHint")} />
          </div>
        </div>
        {showGroup && (
          <div className="grid gap-4 sm:grid-cols-[1fr_8rem]">
            <Field label={t("usenet.group")}>
              <Input value={value.group} onChange={(e) => set({ group: e.target.value })} spellCheck={false} />
            </Field>
            <Field label={t("usenet.segment")}>
              <Input type="number" min={1} max={16384} value={value.segmentKb} onChange={(e) => set({ segmentKb: Number(e.target.value) })} />
            </Field>
          </div>
        )}
      </More>
    </div>
  );
}
