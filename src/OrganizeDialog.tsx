import { useEffect, useRef, useState } from "react";
import { ArrowLeftRight, Sparkles, X } from "lucide-react";
import * as api from "./api";
import { t } from "./i18n";
import {
  answerSchema,
  instructions,
  question,
  readAnswer,
  swap,
  type Suggestion,
} from "./organize";
import type { Track } from "./types";
type Row = Suggestion & { chosen: boolean };
const BATCH = 8;
export default function OrganizeDialog({
  suggestions,
  tracks,
  theme,
  change,
  close,
}: {
  suggestions: Suggestion[];
  tracks: Track[];
  theme: string;
  change: (track: Track) => Promise<void>;
  close: () => void;
}) {
  const dialog = useRef<HTMLDialogElement>(null);
  const alive = useRef(true),
    stop = useRef(false);
  // Kept from the moment it opened: applying changes must not move the rows.
  const [rows, setRows] = useState<Row[]>(() =>
    suggestions.map((item) => ({ ...item, chosen: item.sure })),
  );
  const [ai, setAi] = useState<api.LocalAI | null>(null);
  const [searching, setSearching] = useState(false),
    [thinking, setThinking] = useState(false),
    [saving, setSaving] = useState(false);
  const [status, setStatus] = useState(""),
    [previous, setPrevious] = useState<Track[]>([]);
  const busy = thinking || saving;
  const doubtful = rows.filter((row) => !row.sure).length;
  const chosen = rows.filter(
    (row) => row.chosen && row.title.trim() && row.artist.trim(),
  );
  async function find() {
    setSearching(true);
    try {
      const found = await api.findLocalAI();
      if (alive.current) setAi(found);
    } catch {
      if (alive.current) setAi(null);
    } finally {
      if (alive.current) setSearching(false);
    }
  }
  useEffect(() => {
    alive.current = true;
    const element = dialog.current!;
    element.showModal();
    void find();
    return () => {
      alive.current = false;
      stop.current = true;
      element.close();
    };
  }, []);
  const edit = (id: string, update: (row: Row) => Row) =>
    setRows((list) => list.map((row) => (row.id === id ? update(row) : row)));
  async function ask() {
    if (!ai) return;
    setThinking(true);
    setStatus("");
    stop.current = false;
    const queue = rows.filter((row) => !row.sure);
    const known = [
      ...new Set(rows.filter((row) => row.sure).map((row) => row.artist)),
    ];
    let solved = 0;
    try {
      for (let i = 0; i < queue.length && !stop.current; i += BATCH) {
        const batch = queue.slice(i, i + BATCH);
        setStatus(
          t("Gemma está revisando {done} de {total}…", {
            done: Math.min(i + BATCH, queue.length),
            total: queue.length,
          }),
        );
        const answer = await api.askLocalAI(
          ai,
          instructions,
          question(batch, known),
          answerSchema,
        );
        if (!alive.current) return;
        const reviewed = new Map(
          readAnswer(answer, batch)
            .filter((item) => item.sure)
            .map((item) => [item.id, item]),
        );
        solved += reviewed.size;
        setRows((list) =>
          list.map((row) => {
            const item = reviewed.get(row.id);
            return item ? { ...row, ...item, chosen: true } : row;
          }),
        );
      }
      setStatus(
        t("Gemma resolvió {solved} de {total}. Revísalas antes de aplicar.", {
          solved,
          total: queue.length,
        }),
      );
    } catch (error) {
      if (alive.current) setStatus(String(error));
    } finally {
      if (alive.current) setThinking(false);
    }
  }
  async function apply() {
    setSaving(true);
    setStatus("");
    const originals: Track[] = [],
      saved = new Set<string>();
    try {
      for (const row of chosen) {
        const track = tracks.find((item) => item.id === row.id);
        if (!track) continue;
        await change({
          ...track,
          title: row.title.trim(),
          artist: row.artist.trim(),
          feats: row.feats,
        });
        originals.push(track);
        saved.add(row.id);
      }
      setStatus(t("{count} canciones acomodadas.", { count: saved.size }));
    } catch (error) {
      setStatus(String(error));
    } finally {
      setPrevious((list) => [...list, ...originals]);
      setRows((list) => list.filter((row) => !saved.has(row.id)));
      setSaving(false);
    }
  }
  async function undo() {
    setSaving(true);
    try {
      for (const track of previous) {
        // Only the three fields changed here; a newer cover or favorite is kept.
        const now = tracks.find((item) => item.id === track.id);
        if (now)
          await change({
            ...now,
            title: track.title,
            artist: track.artist,
            feats: track.feats,
          });
      }
      setPrevious([]);
      setStatus(t("Se restauraron los nombres anteriores."));
    } catch (error) {
      setStatus(String(error));
    } finally {
      setSaving(false);
    }
  }
  return (
    <dialog
      ref={dialog}
      className={`editor organize ${theme}`}
      aria-label={t("Acomodar canciones")}
      onKeyDown={(e) => e.stopPropagation()}
      onCancel={(e) => {
        e.preventDefault();
        if (!saving) close();
      }}
    >
      <div className="modal-heading">
        <h2>{t("Acomodar canciones")}</h2>
        <button
          type="button"
          className="icon-button"
          aria-label={t("Cerrar")}
          disabled={saving}
          onClick={close}
        >
          <X size={20} />
        </button>
      </div>
      <p className="modal-description">
        {t(
          "Separa el título y el artista que vienen juntos en el nombre. Revisa la lista y aplica solo lo correcto; tus archivos no se modifican.",
        )}
      </p>
      {doubtful > 0 && (
        <div className="organize-ai">
          <Sparkles size={16} />
          <span>
            {searching
              ? t("Buscando Gemma en tu PC…")
              : ai
                ? t("{count} dudosas. {model} puede revisarlas en tu PC.", {
                    count: doubtful,
                    model: ai.model,
                  })
                : t(
                    "{count} dudosas. Para revisarlas con Gemma, abre el programa donde la usas y activa su servidor local.",
                    { count: doubtful },
                  )}
          </span>
          {ai ? (
            <button
              type="button"
              className="secondary"
              disabled={saving}
              onClick={() => {
                if (thinking) stop.current = true;
                else void ask();
              }}
            >
              {thinking ? t("Detener") : t("Revisar con Gemma")}
            </button>
          ) : (
            <button
              type="button"
              className="secondary"
              disabled={searching}
              onClick={() => void find()}
            >
              {t("Buscar otra vez")}
            </button>
          )}
        </div>
      )}
      <ul className="organize-list">
        {rows.map((row) => (
          <li key={row.id} className={row.sure ? "" : "doubtful"}>
            <input
              type="checkbox"
              checked={row.chosen}
              disabled={busy}
              aria-label={t("Aplicar a {name}", { name: row.original })}
              onChange={(e) => {
                const value = e.target.checked;
                edit(row.id, (r) => ({ ...r, chosen: value }));
              }}
            />
            <div>
              <small>{row.original}</small>
              <div className="organize-fields">
                <input
                  aria-label={t("Título")}
                  maxLength={500}
                  value={row.title}
                  disabled={busy}
                  onChange={(e) => {
                    const value = e.target.value;
                    edit(row.id, (r) => ({ ...r, title: value }));
                  }}
                />
                <button
                  type="button"
                  className="icon-button"
                  aria-label={t("Intercambiar título y artista")}
                  title={t("Intercambiar título y artista")}
                  disabled={busy}
                  onClick={() =>
                    edit(row.id, (r) => ({ ...swap(r), chosen: true }))
                  }
                >
                  <ArrowLeftRight size={15} />
                </button>
                <input
                  aria-label={t("Artista")}
                  maxLength={500}
                  value={row.artist}
                  disabled={busy}
                  onChange={(e) => {
                    const value = e.target.value;
                    edit(row.id, (r) => ({ ...r, artist: value }));
                  }}
                />
              </div>
            </div>
          </li>
        ))}
      </ul>
      {status && <p role="status">{status}</p>}
      <div className="organize-actions">
        {previous.length > 0 && (
          <button
            type="button"
            className="secondary"
            disabled={busy}
            onClick={() => void undo()}
          >
            {t("Deshacer")}
          </button>
        )}
        <button
          type="button"
          className="primary"
          disabled={busy || !chosen.length}
          onClick={() => void apply()}
        >
          {t("Aplicar a {count} canciones", { count: chosen.length })}
        </button>
      </div>
    </dialog>
  );
}
