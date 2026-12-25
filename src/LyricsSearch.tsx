import { t } from "./i18n";
import { useEffect, useState } from "react";
import type { Track } from "./types";
import {
  searchLyrics,
  lyricText,
  fromExtension,
  type LyricResult,
} from "./lyrics-search";
import * as api from "./api";

export default function LyricsSearch({
  track,
  apply,
}: {
  track: Track;
  apply: (text: string) => void;
}) {
  const [results, setResults] = useState<LyricResult[]>([]);
  const [busy, setBusy] = useState(false),
    [error, setError] = useState("");
  const [selected, setSelected] = useState<LyricResult>();
  const [extensions, setExtensions] = useState(false);
  useEffect(() => {
    if (!api.native) return;
    void api
      .listExtensions()
      .then((l) =>
        setExtensions(
          l.extensions.some(
            (e) => e.enabled && e.manifest.types.includes("lyrics_provider"),
          ),
        ),
      )
      .catch(() => setExtensions(false));
  }, []);
  async function search(work: () => Promise<LyricResult[]>) {
    setBusy(true);
    setError("");
    setSelected(undefined);
    try {
      const found = await work();
      setResults(found);
      if (!found.length)
        setError(t("Sin coincidencias. Puedes escribir la letra manualmente."));
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  return (
    <section className="lyrics-search">
      <button
        type="button"
        disabled={busy}
        onClick={() => void search(() => searchLyrics(track))}
      >
        {busy ? t("Buscando…") : t("Buscar letra en LRCLIB")}
      </button>
      {extensions && (
        <button
          type="button"
          className="secondary"
          disabled={busy}
          onClick={() =>
            void search(async () => {
              const found = await api.searchExtensionLyrics(
                api.extensionQuery(track),
              );
              const mapped = fromExtension(found.results, track);
              if (!mapped.length && found.errors.length)
                throw new Error(
                  found.errors
                    .map((e) => `${e.providerId}: ${e.message.split("\n")[0]}`)
                    .join(" · "),
                );
              return mapped;
            })
          }
        >
          {t("Buscar con extensiones")}
        </button>
      )}
      <small>
        {t("Envía título y artista a LRCLIB. El audio se queda en tu equipo.")}
      </small>
      {error && <p role="status">{error}</p>}
      {results.length > 0 && (
        <select
          aria-label={t("Coincidencia de letra")}
          value={selected?.id ?? ""}
          onChange={(e) =>
            setSelected(results.find((r) => r.id === Number(e.target.value)))
          }
        >
          <option value="">{t("Elige una versión…")}</option>
          {results.map((r) => (
            <option key={r.id} value={r.id}>
              {r.provider ? `${r.provider} · ` : ""}
              {r.trackName} · {r.artistName} · {Math.round(r.duration)} s ·{" "}
              {r.syncedLyrics ? t("Sincronizada") : t("Texto")}
            </option>
          ))}
        </select>
      )}
      {selected && (
        <>
          <pre className="lyrics-search-preview">{lyricText(selected)}</pre>
          <button
            type="button"
            onClick={() => {
              apply(lyricText(selected));
              setResults([]);
              setSelected(undefined);
            }}
          >
            {t("Usar esta letra en el borrador")}
          </button>
        </>
      )}
    </section>
  );
}
