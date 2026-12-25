import { t } from "./i18n";
import { useEffect, useState } from "react";
import { FolderOpen, Puzzle, ShieldCheck, Trash2, Upload } from "lucide-react";
import * as api from "./api";

const typeLabel = (type: string) =>
  type === "metadata_provider"
    ? t("Metadatos")
    : type === "lyrics_provider"
      ? t("Letras")
      : type;

function SettingInput({
  setting,
  value,
  change,
}: {
  setting: api.ExtensionSetting;
  value: unknown;
  change: (value: unknown) => void;
}) {
  if (setting.type === "boolean" || typeof setting.default === "boolean")
    return (
      <label className="toggle-label">
        <span>
          <strong>{setting.label}</strong>
          {setting.description && <small>{setting.description}</small>}
        </span>
        <input
          type="checkbox"
          checked={value === true}
          onChange={(e) => change(e.target.checked)}
        />
      </label>
    );
  const options = setting.options
    .map((o) =>
      typeof o === "object" && o
        ? String(
            (o as { value?: unknown; id?: unknown }).value ??
              (o as { id?: unknown }).id ??
              "",
          )
        : String(o),
    )
    .filter(Boolean);
  return (
    <label className="settings-field">
      {setting.label}
      {options.length > 0 ? (
        <select
          value={String(value ?? "")}
          onChange={(e) => change(e.target.value)}
        >
          {options.map((o) => (
            <option key={o} value={o}>
              {o}
            </option>
          ))}
        </select>
      ) : (
        <input
          type={setting.secret ? "password" : "text"}
          maxLength={4000}
          value={value === null || value === undefined ? "" : String(value)}
          onChange={(e) => change(e.target.value)}
        />
      )}
      {setting.description && (
        <small className="settings-help">{setting.description}</small>
      )}
    </label>
  );
}

export default function ExtensionsPanel() {
  const [listing, setListing] = useState<api.ExtensionListing>({
      extensions: [],
      broken: [],
    }),
    [preview, setPreview] = useState<api.ExtensionPreview | null>(null),
    [editing, setEditing] = useState<string | null>(null),
    [draft, setDraft] = useState<Record<string, unknown>>({}),
    [removing, setRemoving] = useState<string | null>(null),
    [busy, setBusy] = useState(false),
    [error, setError] = useState(""),
    [notice, setNotice] = useState("");
  const refresh = () =>
    api
      .listExtensions()
      .then(setListing)
      .catch((e) => setError(String(e)));
  useEffect(() => {
    void refresh();
  }, []);
  async function run(work: () => Promise<unknown>) {
    setBusy(true);
    setError("");
    setNotice("");
    try {
      await work();
    } catch (e) {
      setError(String(e));
    } finally {
      setBusy(false);
    }
  }
  const pick = (folder: boolean) =>
    run(async () => {
      const found = await api.pickExtension(folder);
      if (found) setPreview(found);
    });
  return (
    <div className="extensions-panel">
      <p className="modal-description">
        {t(
          "Las extensiones buscan metadatos y letras solo cuando lo pides. No descargan audio ni leen tus archivos.",
        )}
      </p>
      {!api.native && (
        <p className="settings-help">
          {t("Las extensiones están disponibles en la app de Windows.")}
        </p>
      )}
      <div className="extensions-actions">
        <button
          type="button"
          className="secondary"
          disabled={busy || !api.native}
          onClick={() => void pick(false)}
        >
          <Upload size={15} />
          {t("Instalar desde ZIP")}
        </button>
        <button
          type="button"
          className="secondary"
          disabled={busy || !api.native}
          onClick={() => void pick(true)}
        >
          <FolderOpen size={15} />
          {t("Instalar desde carpeta")}
        </button>
      </div>

      {preview && (
        <section
          className="extension-preview"
          aria-label={t("Revisar extensión")}
        >
          <h3>
            <ShieldCheck size={16} />
            {t("Revisa antes de instalar")}
          </h3>
          <p>
            <strong>{preview.manifest.displayName}</strong>{" "}
            {preview.manifest.version}
            {preview.manifest.author ? ` · ${preview.manifest.author}` : ""}
          </p>
          {preview.manifest.description && (
            <p className="settings-help">{preview.manifest.description}</p>
          )}
          <dl>
            <dt>{t("Tipo")}</dt>
            <dd>{preview.manifest.types.map(typeLabel).join(", ")}</dd>
            <dt>{t("Se conectará a")}</dt>
            <dd>
              {preview.manifest.network.length
                ? preview.manifest.network.join(", ")
                : t("Ningún sitio")}
            </dd>
            <dt>{t("Datos propios")}</dt>
            <dd>
              {preview.manifest.storage
                ? t("Guarda datos en este equipo")
                : t("No guarda datos")}
            </dd>
            <dt>SHA-256</dt>
            <dd className="extension-hash">{preview.sha256}</dd>
          </dl>
          {preview.ignored.length > 0 && (
            <p className="settings-help">
              {t("Se ignorarán estos archivos: {p0}", {
                p0: preview.ignored.join(", "),
              })}
            </p>
          )}
          <p className="settings-help">
            {t(
              "Solo instala extensiones de fuentes en las que confíes. Quedará desactivada hasta que la actives.",
            )}
          </p>
          <div className="extensions-actions">
            <button
              type="button"
              disabled={busy}
              onClick={() =>
                void run(async () => {
                  const installed = await api.installExtension(preview);
                  setPreview(null);
                  setNotice(
                    t("«{p0}» se instaló desactivada.", {
                      p0: installed.manifest.displayName,
                    }),
                  );
                  await refresh();
                })
              }
            >
              {t("Instalar")}
            </button>
            <button
              type="button"
              className="text-button"
              disabled={busy}
              onClick={() => setPreview(null)}
            >
              {t("Cancelar")}
            </button>
          </div>
        </section>
      )}

      {notice && <p role="status">{notice}</p>}
      {error && <p className="form-error">{error}</p>}

      <div className="settings-section">
        <h3>{t("Instaladas")}</h3>
        {listing.extensions.length === 0 && listing.broken.length === 0 && (
          <p className="settings-help">{t("Todavía no hay extensiones.")}</p>
        )}
        {listing.extensions.map((ext) => {
          const m = ext.manifest;
          return (
            <article className="extension-item" key={m.id}>
              <Puzzle size={18} aria-hidden="true" />
              <div>
                <label className="toggle-label">
                  <span>
                    <strong>
                      {m.displayName} · {m.version}
                    </strong>
                    <small>
                      {m.types.map(typeLabel).join(", ")}
                      {" · "}
                      {m.network.length
                        ? t("Se conecta a {p0}", { p0: m.network.join(", ") })
                        : t("Sin conexión")}
                    </small>
                  </span>
                  <input
                    type="checkbox"
                    aria-label={t("Activar {p0}", { p0: m.displayName })}
                    checked={ext.enabled}
                    disabled={busy}
                    onChange={(e) => {
                      const enabled = e.target.checked;
                      void run(async () => {
                        await api.setExtensionEnabled(m.id, enabled);
                        await refresh();
                      });
                    }}
                  />
                </label>
                <div className="extensions-actions">
                  {m.settings.length > 0 && (
                    <button
                      type="button"
                      className="text-button"
                      onClick={() => {
                        setEditing(editing === m.id ? null : m.id);
                        setDraft(ext.settings);
                      }}
                    >
                      {editing === m.id ? t("Ocultar ajustes") : t("Ajustes")}
                    </button>
                  )}
                  <button
                    type="button"
                    className="text-button danger"
                    onClick={() => setRemoving(m.id)}
                  >
                    <Trash2 size={13} />
                    {t("Quitar")}
                  </button>
                </div>
                {removing === m.id && (
                  <div className="extension-confirm" role="alert">
                    <p>
                      {t(
                        "Se quitará «{p0}» y los datos que guardó. Tu biblioteca no cambia.",
                        { p0: m.displayName },
                      )}
                    </p>
                    <button
                      type="button"
                      className="danger"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          await api.removeExtension(m.id);
                          setRemoving(null);
                          await refresh();
                        })
                      }
                    >
                      {t("Quitar extensión")}
                    </button>
                    <button
                      type="button"
                      className="text-button"
                      onClick={() => setRemoving(null)}
                    >
                      {t("Cancelar")}
                    </button>
                  </div>
                )}
                {editing === m.id && (
                  <div className="extension-settings">
                    {m.settings.map((s) => (
                      <SettingInput
                        key={s.key}
                        setting={s}
                        value={draft[s.key]}
                        change={(value) =>
                          setDraft((d) => ({ ...d, [s.key]: value }))
                        }
                      />
                    ))}
                    <p className="settings-help">
                      {t(
                        "Los ajustes se guardan en este equipo sin cifrar. No pegues contraseñas.",
                      )}
                    </p>
                    <button
                      type="button"
                      disabled={busy}
                      onClick={() =>
                        void run(async () => {
                          await api.saveExtensionSettings(m.id, draft);
                          setEditing(null);
                          setNotice(t("Ajustes guardados."));
                          await refresh();
                        })
                      }
                    >
                      {t("Guardar ajustes")}
                    </button>
                  </div>
                )}
              </div>
            </article>
          );
        })}
        {listing.broken.map((b) => (
          <article className="extension-item broken" key={b.id}>
            <Puzzle size={18} aria-hidden="true" />
            <div>
              <strong>{b.id}</strong>
              <p className="form-error">{b.error}</p>
              <button
                type="button"
                className="text-button danger"
                disabled={busy}
                onClick={() =>
                  void run(async () => {
                    await api.removeExtension(b.id);
                    await refresh();
                  })
                }
              >
                {t("Quitar")}
              </button>
            </div>
          </article>
        ))}
      </div>
    </div>
  );
}
