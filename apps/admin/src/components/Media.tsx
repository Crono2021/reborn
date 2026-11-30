import { Badge, Button, Input, cn } from "@reborn/ui";
import { useState } from "react";
import { useTranslation } from "react-i18next";
import type { Kind, MediaMeta, RowMeta } from "../lib/api";

/** "" = all. */
export type KindTab = Kind | "";

/** Películas · Series · Todos. */
export function KindTabs({ value, onChange }: { value: KindTab; onChange: (v: KindTab) => void }) {
  const { t } = useTranslation();
  const tabs: [KindTab, string][] = [
    ["movie", t("media.movies")],
    ["series", t("media.series")],
    ["", t("media.all")],
  ];
  return (
    <div role="tablist" className="flex gap-1 border-b border-slate-200 px-4 dark:border-slate-800">
      {tabs.map(([v, label]) => (
        <button
          key={v || "all"}
          type="button"
          role="tab"
          aria-selected={value === v}
          onClick={() => onChange(v)}
          className={cn(
            "-mb-px border-b-2 px-3 py-2 text-sm font-medium",
            value === v
              ? "border-sky-600 text-sky-700 dark:text-sky-400"
              : "border-transparent text-slate-500 hover:text-slate-800 dark:hover:text-slate-200",
          )}
        >
          {label}
        </button>
      ))}
    </div>
  );
}

const pad = (n: number) => String(n).padStart(2, "0");

/** Kind, TMDB (linked), S01E03, quality and audio. */
export function MetaBadges({ m }: { m: RowMeta }) {
  const { t } = useTranslation();
  if (!m.kind) return <Badge tone="warn">{t("media.missing")}</Badge>;
  return (
    <>
      {m.tmdb_id && (
        <a
          href={`https://www.themoviedb.org/${m.kind === "series" ? "tv" : "movie"}/${m.tmdb_id}`}
          target="_blank"
          rel="noreferrer noopener"
          className="text-xs text-sky-700 underline dark:text-sky-400"
        >
          TMDB {m.tmdb_id}
        </a>
      )}
      {m.kind === "series" && m.season != null && m.episode != null && (
        <Badge tone="info">
          T{pad(m.season)}E{pad(m.episode)}
        </Badge>
      )}
      {m.quality && <Badge>{m.quality}</Badge>}
      {m.audio && <Badge>{m.audio}</Badge>}
    </>
  );
}

type Draft = { kind: Kind; tmdb_id: string; season: string; episode: string; quality: string; audio: string };

const toDraft = (m: RowMeta, fallback: Kind): Draft => ({
  kind: m.kind ?? fallback,
  tmdb_id: m.tmdb_id ? String(m.tmdb_id) : "",
  season: m.season != null ? String(m.season) : "",
  episode: m.episode != null ? String(m.episode) : "",
  quality: m.quality ?? "",
  audio: m.audio ?? "",
});

/** Complete metadata, or null while something required is missing. */
function fromDraft(d: Draft): MediaMeta | null {
  const num = (v: string) => (/^\d+$/.test(v) ? Number(v) : null);
  const tmdb = num(d.tmdb_id);
  const season = num(d.season);
  const episode = num(d.episode);
  if (!tmdb || !d.quality.trim() || !d.audio.trim()) return null;
  if (d.kind === "series" && (season == null || episode == null)) return null;
  return {
    kind: d.kind,
    tmdb_id: tmdb,
    season: d.kind === "series" ? season : null,
    episode: d.kind === "series" ? episode : null,
    quality: d.quality.trim(),
    audio: d.audio.trim(),
  };
}

/** Badges plus an inline editor where every field is required. */
export function MetaCell({ m, fallbackKind, save }: { m: RowMeta; fallbackKind: Kind; save: (m: MediaMeta) => Promise<unknown> }) {
  const { t } = useTranslation();
  const [edit, setEdit] = useState<Draft | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (!edit)
    return (
      <div className="mt-1 flex flex-wrap items-center gap-1">
        <MetaBadges m={m} />
        <button
          type="button"
          className="text-xs text-slate-500 underline hover:text-slate-800 dark:hover:text-slate-200"
          onClick={() => setEdit(toDraft(m, fallbackKind))}
        >
          {t("media.edit")}
        </button>
      </div>
    );
  const valid = fromDraft(edit);
  const field = (k: Exclude<keyof Draft, "kind">, cls: string, numeric = false) => (
    <Input
      className={cn("h-8", cls)}
      placeholder={t(`media.${k}`)}
      aria-label={t(`media.${k}`)}
      inputMode={numeric ? "numeric" : undefined}
      maxLength={numeric ? 8 : 64}
      value={edit[k]}
      onChange={(e) => setEdit({ ...edit, [k]: numeric ? e.target.value.replace(/\D/g, "") : e.target.value })}
    />
  );
  return (
    <div className="mt-1 flex flex-wrap items-center gap-1">
      <select
        className="h-8 rounded-md border border-slate-300 bg-transparent px-2 text-sm dark:border-slate-700"
        aria-label={t("media.kind")}
        value={edit.kind}
        onChange={(e) => setEdit({ ...edit, kind: e.target.value as Kind })}
      >
        <option value="movie">{t("media.movie")}</option>
        <option value="series">{t("media.serie")}</option>
      </select>
      {field("tmdb_id", "w-24", true)}
      {edit.kind === "series" && field("season", "w-20", true)}
      {edit.kind === "series" && field("episode", "w-20", true)}
      {field("quality", "w-28")}
      {field("audio", "w-40")}
      <Button
        size="sm"
        disabled={!valid}
        onClick={async () => {
          if (!valid) return;
          try {
            setError(null);
            await save(valid);
            setEdit(null);
          } catch (e) {
            setError(String((e as Error).message));
          }
        }}
      >
        {t("media.save")}
      </Button>
      <Button size="sm" variant="ghost" onClick={() => setEdit(null)}>
        {t("media.cancel")}
      </Button>
      {error && <span className="text-xs text-red-600">{error}</span>}
    </div>
  );
}

/** Column format of the import text for each kind. */
export const IMPORT_FORMAT: Record<Kind, { header: string; example: string }> = {
  movie: {
    header: "tmdb,enlace,prioridad,calidad,audio",
    example: '78,https://…,0,1080p,"spa, eng AC3 5.1"',
  },
  series: {
    header: "tmdb,temporada,episodio,enlace,prioridad,calidad,audio",
    example: '1399,1,3,https://…,0,1080p,"spa, eng AC3 5.1"',
  },
};
