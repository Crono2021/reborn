import type { Tone } from "@reborn/ui";

export function ago(ts: number | null | undefined, lang: string): string {
  if (!ts) return "—";
  const s = Math.max(0, Math.floor(Date.now() / 1000 - ts));
  const rtf = new Intl.RelativeTimeFormat(lang, { numeric: "auto" });
  if (s < 60) return rtf.format(-s, "second");
  if (s < 3600) return rtf.format(-Math.floor(s / 60), "minute");
  if (s < 86400) return rtf.format(-Math.floor(s / 3600), "hour");
  return rtf.format(-Math.floor(s / 86400), "day");
}

export function stateTone(s: string): Tone {
  if (["completed", "reused", "available", "confirmed"].includes(s)) return "good";
  if (["failed", "cancelled", "provider_restricted", "disconnected"].includes(s)) return "bad";
  if (["running", "assigned", "transferring"].includes(s)) return "info";
  if (["retrying", "resting", "quota_reached", "outside_schedule", "probable", "paused"].includes(s)) return "warn";
  return "neutral";
}
