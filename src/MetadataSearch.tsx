import { t } from "./i18n";
import { useEffect, useState } from "react";
import type { Track } from "./types";
import * as api from "./api";

/** Busca datos de la canción con las extensiones activadas y los aplica al borrador. */
export default function MetadataSearch({
  track,
  apply,
}: {
  track: Track;
  apply: (patch: Partial<Track>) => void;
}) {
  const [available, setAvailable] = useState(false),
    [results, setResults] = useState<api.MetadataCandidate[]>([]),
    [errors, setErrors] = useState<api.ProviderError[]>([]),
    [selected, setSelected] = useState<number>(-1),
    [withCover, setWithCover] = useState(true),
    [busy, setBusy] = useState(false),
    [error, setError] = useState("");
  useEffect(() => {
    if (!api.native) return;
    void api
      .listExtensions()
      .then((l) =>
        setAvailable(
          l.extensions.some(
            (e) => e.enabled && e.manifest.types.includes("metadata_provider"),
          ),
        ),
      )
      .catch(() => setAvailable(false));
  }, []);
  if (!available) return null;
  const choice = results[selected];
  return (
    <section className="lyrics-search metadata-search">
      <button
        type="button"
        className="secondary"
        disabled={busy}
        onClick={async () => {
          setBusy(true);
          setError("");
          setSelected(-1);
          try {
            const found = await api.searchExtensionMetadata(
              api.extensionQuery(track),
            );
            setResults(found.results);
            setErrors(found.errors);
            if (!found.results.length && !found.errors.length)
              setError(t("Sin coincidencias en las extensiones."));
          } catch (e) {
            setError(String(e));
          } finally {
            setBusy(false);
          }
        }}
      >
        {busy ? t("Buscando…") : t("Buscar datos con extensiones")}
      </button>
      <small>
        {t(
          "Envía título y artista a las extensiones activadas. El audio se queda en tu equipo.",
        )}
      </small>
      {error && <p role="status">{error}</p>}
      {errors.map((e) => (
        <p className="form-error" key={e.providerId}>
          {e.providerId}: {e.message.split("\n")[0]}
        </p>
      ))}
      {results.length > 0 && (
        <select
          aria-label={t("Coincidencia de datos")}
          value={selected}
          onChange={(e) => setSelected(Number(e.target.value))}
        >
          <option value={-1}>{t("Elige una versión…")}</option>
          {results.map((r, i) => (
            <option key={`${r.providerId}:${r.id}:${i}`} value={i}>
              {r.title} · {r.artist} · {r.album || "—"}
              {r.duration ? ` · ${Math.round(r.duration)} s` : ""} ·{" "}
              {r.providerId}
            </option>
          ))}
        </select>
      )}
      {choice && (
        <>
          <dl className="metadata-diff">
            {(
              [
                [t("Título"), track.title, choice.title],
                [t("Artista"), track.artist, choice.artist],
                [t("Álbum"), track.album, choice.album],
              ] as const
            ).map(([label, before, after]) => (
              <div key={label}>
                <dt>{label}</dt>
                <dd>
                  {before || "—"} → <strong>{after || before || "—"}</strong>
                </dd>
              </div>
            ))}
          </dl>
          {choice.coverUrl && (
            <label className="toggle-label">
              <span>
                <strong>{t("Incluir portada")}</strong>
                <small>
                  {t("Se descarga y se guarda reducida en este equipo.")}
                </small>
              </span>
              <input
                type="checkbox"
                checked={withCover}
                onChange={(e) => setWithCover(e.target.checked)}
              />
            </label>
          )}
          <button
            type="button"
            disabled={busy}
            onClick={async () => {
              setBusy(true);
              setError("");
              try {
                const patch: Partial<Track> = {
                  title: choice.title || track.title,
                  artist: choice.artist || track.artist,
                  album: choice.album || track.album,
                };
                if (withCover && choice.coverUrl)
                  patch.cover = await api.fetchExtensionCover(
                    choice.providerId,
                    choice.coverUrl,
                  );
                apply(patch);
                setResults([]);
                setSelected(-1);
              } catch (e) {
                setError(String(e));
              } finally {
                setBusy(false);
              }
            }}
          >
            {t("Usar estos datos en el borrador")}
          </button>
        </>
      )}
    </section>
  );
}
