//! Extensiones instaladas, su estado (activadas/ajustes) y las búsquedas que lanza el usuario.

use crate::manifest::{self, Manifest, LYRICS, METADATA};
use crate::package::{self, Preview};
use crate::policy::NetworkPolicy;
use crate::results::{self, LyricsCandidate, MetadataCandidate};
use crate::runtime::{self, Invocation, Limits};
use crate::LogEntry;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};

const MAX_COVER_BYTES: usize = 20 * 1024 * 1024;
const MAX_SETTING_CHARS: usize = 4_000;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Installed {
    pub manifest: Manifest,
    pub enabled: bool,
    pub settings: Map<String, Value>,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Broken {
    pub id: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Listing {
    pub extensions: Vec<Installed>,
    pub broken: Vec<Broken>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderError {
    pub provider_id: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Search<T> {
    pub results: Vec<T>,
    pub errors: Vec<ProviderError>,
    pub logs: Vec<(String, LogEntry)>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TrackQuery {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration: f64,
}

#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    enabled: Map<String, Value>,
    settings: Map<String, Value>,
}

pub struct Manager {
    root: PathBuf,
    data: PathBuf,
    policy: NetworkPolicy,
    limits: Limits,
    lock: Mutex<()>,
}

struct Loaded {
    manifest: Manifest,
    source: String,
    settings: Value,
}

fn score(c: &MetadataCandidate, q: &TrackQuery) -> i32 {
    let norm = |s: &str| {
        s.to_lowercase()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut s = 0;
    if norm(&c.title) == norm(&q.title) {
        s += 4
    } else if norm(&c.title).contains(&norm(&q.title)) {
        s += 2
    }
    if !q.artist.is_empty() && norm(&c.artist).contains(&norm(&q.artist)) {
        s += 2
    }
    if q.duration > 0.0 && c.duration > 0.0 && (c.duration - q.duration).abs() <= 3.0 {
        s += 2
    }
    if !q.album.is_empty() && norm(&c.album) == norm(&q.album) {
        s += 1
    }
    s
}

impl Manager {
    pub fn new(root: PathBuf, data: PathBuf) -> Self {
        Self::with_policy(root, data, NetworkPolicy::default(), Limits::default())
    }

    pub fn with_policy(
        root: PathBuf,
        data: PathBuf,
        policy: NetworkPolicy,
        limits: Limits,
    ) -> Self {
        Self {
            root,
            data,
            policy,
            limits,
            lock: Mutex::new(()),
        }
    }

    fn state_path(&self) -> PathBuf {
        self.root.join("state.json")
    }

    fn read_state(&self) -> State {
        fs::read_to_string(self.state_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn write_state(&self, state: &State) -> Result<(), String> {
        fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let tmp = self.root.join("state.json.tmp");
        fs::write(
            &tmp,
            serde_json::to_string_pretty(state).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        fs::rename(tmp, self.state_path()).map_err(|e| e.to_string())
    }

    fn update_state(&self, change: impl FnOnce(&mut State)) -> Result<(), String> {
        let _guard = self.lock.lock().map_err(|_| "Extensiones ocupadas.")?;
        let mut state = self.read_state();
        change(&mut state);
        self.write_state(&state)
    }

    fn dir(&self, id: &str) -> Result<PathBuf, String> {
        if !manifest::valid_id(id) {
            return Err("Identificador de extensión inválido.".into());
        }
        Ok(self.root.join(id))
    }

    fn settings_for(manifest: &Manifest, state: &State) -> Map<String, Value> {
        let stored = state.settings.get(&manifest.id).and_then(Value::as_object);
        manifest
            .settings
            .iter()
            .map(|s| {
                let value = stored
                    .and_then(|m| m.get(&s.key))
                    .cloned()
                    .unwrap_or_else(|| s.default.clone());
                (s.key.clone(), value)
            })
            .collect()
    }

    fn load(&self, id: &str, state: &State) -> Result<Loaded, String> {
        let dir = self.dir(id)?;
        let text = fs::read_to_string(dir.join("manifest.json"))
            .map_err(|_| format!("«{id}» no está instalada."))?;
        let manifest = manifest::parse(&text)?;
        if manifest.id != id {
            return Err(format!(
                "La carpeta «{id}» contiene otra extensión («{}»).",
                manifest.id
            ));
        }
        let source = fs::read_to_string(dir.join("index.js"))
            .map_err(|_| format!("«{id}» no tiene index.js."))?;
        let settings = Value::Object(Self::settings_for(&manifest, state));
        Ok(Loaded {
            manifest,
            source,
            settings,
        })
    }

    pub fn list(&self) -> Listing {
        let state = self.read_state();
        let mut listing = Listing {
            extensions: Vec::new(),
            broken: Vec::new(),
        };
        let Ok(entries) = fs::read_dir(&self.root) else {
            return listing;
        };
        for entry in entries.flatten() {
            let id = entry.file_name().to_string_lossy().to_string();
            if id.starts_with('.') || !entry.path().is_dir() {
                continue;
            }
            match self.load(&id, &state) {
                Ok(loaded) => listing.extensions.push(Installed {
                    enabled: state
                        .enabled
                        .get(&id)
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    settings: Self::settings_for(&loaded.manifest, &state),
                    sha256: fs::read_to_string(entry.path().join(".sha256"))
                        .unwrap_or_default()
                        .trim()
                        .to_string(),
                    manifest: loaded.manifest,
                }),
                Err(error) => listing.broken.push(Broken { id, error }),
            }
        }
        listing.extensions.sort_by(|a, b| {
            a.manifest
                .display_name
                .to_lowercase()
                .cmp(&b.manifest.display_name.to_lowercase())
        });
        listing
    }

    pub fn inspect(&self, path: &Path) -> Result<Preview, String> {
        Ok(package::read(path)?.preview)
    }

    /// Instala desactivada: el usuario la activa explícitamente después.
    pub fn install(&self, path: &Path, sha256: &str) -> Result<Installed, String> {
        let manifest = package::install(&self.root, path, sha256)?;
        let id = manifest.id.clone();
        self.update_state(|s| {
            s.enabled.insert(id.clone(), json!(false));
        })?;
        self.list()
            .extensions
            .into_iter()
            .find(|e| e.manifest.id == id)
            .ok_or_else(|| "La extensión se instaló pero no se pudo leer.".into())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        self.load(id, &self.read_state())?;
        self.update_state(|s| {
            s.enabled.insert(id.to_string(), json!(enabled));
        })
    }

    pub fn save_settings(
        &self,
        id: &str,
        values: Map<String, Value>,
    ) -> Result<Map<String, Value>, String> {
        let loaded = self.load(id, &self.read_state())?;
        let mut clean = Map::new();
        for setting in &loaded.manifest.settings {
            let Some(value) = values.get(&setting.key) else {
                continue;
            };
            let accepted = match value {
                Value::String(s) if s.chars().count() <= MAX_SETTING_CHARS => true,
                Value::Bool(_) | Value::Number(_) | Value::Null => true,
                _ => false,
            };
            if !accepted {
                return Err(format!("Valor no válido para «{}».", setting.label));
            }
            clean.insert(setting.key.clone(), value.clone());
        }
        self.update_state(|s| {
            s.settings.insert(id.to_string(), Value::Object(clean));
        })?;
        Ok(Self::settings_for(&loaded.manifest, &self.read_state()))
    }

    pub fn remove(&self, id: &str) -> Result<(), String> {
        let dir = self.dir(id)?;
        if dir.exists() {
            fs::remove_dir_all(&dir).map_err(|e| format!("No se pudo quitar la extensión: {e}"))?;
        }
        let data = self.data.join(id);
        if data.exists() {
            let _ = fs::remove_dir_all(data);
        }
        self.update_state(|s| {
            s.enabled.remove(id);
            s.settings.remove(id);
        })
    }

    fn invocation<'a>(&self, loaded: &'a Loaded) -> Invocation<'a> {
        Invocation {
            manifest: &loaded.manifest,
            source: &loaded.source,
            settings: loaded.settings.clone(),
            storage_file: loaded
                .manifest
                .storage
                .then(|| self.data.join(&loaded.manifest.id).join("storage.json")),
            policy: self.policy.clone(),
            limits: self.limits.clone(),
        }
    }

    fn providers(&self, kind: &str, only: Option<&str>) -> Result<Vec<Loaded>, String> {
        let state = self.read_state();
        let listing = self.list();
        let chosen: Vec<Loaded> = listing
            .extensions
            .iter()
            .filter(|e| {
                e.enabled && e.manifest.provides(kind) && only.is_none_or(|id| id == e.manifest.id)
            })
            .filter_map(|e| self.load(&e.manifest.id, &state).ok())
            .collect();
        if chosen.is_empty() {
            return Err(if kind == LYRICS {
                "No hay extensiones de letras activadas.".into()
            } else {
                "No hay extensiones de metadatos activadas.".into()
            });
        }
        Ok(chosen)
    }

    /// Ejecuta cada proveedor en su propio hilo y runtime; los errores no detienen a los demás.
    fn run_all<T: Send>(
        &self,
        providers: &[Loaded],
        work: impl Fn(&Self, &Loaded) -> (Result<Vec<T>, String>, Vec<LogEntry>) + Sync,
    ) -> Search<T> {
        let outputs: Vec<_> = std::thread::scope(|scope| {
            let handles: Vec<_> = providers
                .iter()
                .map(|p| (p.manifest.id.clone(), scope.spawn(|| work(self, p))))
                .collect();
            handles
                .into_iter()
                .map(|(id, h)| {
                    (
                        id,
                        h.join()
                            .unwrap_or_else(|_| (Err("La extensión falló.".into()), Vec::new())),
                    )
                })
                .collect()
        });
        let mut search = Search {
            results: Vec::new(),
            errors: Vec::new(),
            logs: Vec::new(),
        };
        for (id, (result, logs)) in outputs {
            match result {
                Ok(items) => search.results.extend(items),
                Err(message) => search.errors.push(ProviderError {
                    provider_id: id.clone(),
                    message,
                }),
            }
            search
                .logs
                .extend(logs.into_iter().map(|l| (id.clone(), l)));
        }
        search
    }

    pub fn search_metadata(
        &self,
        query: &TrackQuery,
        only: Option<&str>,
    ) -> Result<Search<MetadataCandidate>, String> {
        let text = format!("{} {}", query.title.trim(), query.artist.trim())
            .trim()
            .to_string();
        if text.is_empty() {
            return Err("Escribe al menos el título para buscar.".into());
        }
        let providers = self.providers(METADATA, only)?;
        let mut search = self.run_all(&providers, |this, loaded| {
            let first = this
                .invocation(loaded)
                .call("searchTracks", vec![json!(text), json!(10)]);
            let outcome = match first {
                Ok(outcome) if outcome.value.is_none() => this
                    .invocation(loaded)
                    .call("customSearch", vec![json!(text), json!({"limit": 10})]),
                other => other,
            };
            match outcome {
                Ok(o) => (
                    Ok(o.value
                        .map(|v| results::metadata(&v, &loaded.manifest.id))
                        .unwrap_or_default()),
                    o.logs,
                ),
                Err(e) => (Err(e), Vec::new()),
            }
        });
        search.results.sort_by_key(|c| -score(c, query));
        Ok(search)
    }

    pub fn search_lyrics(
        &self,
        query: &TrackQuery,
        only: Option<&str>,
    ) -> Result<Search<LyricsCandidate>, String> {
        if query.title.trim().is_empty() {
            return Err("La canción necesita un título para buscar su letra.".into());
        }
        let providers = self.providers(LYRICS, only)?;
        Ok(self.run_all(&providers, |this, loaded| {
            let args = vec![
                json!(query.title),
                json!(query.artist),
                json!(query.album),
                json!(query.duration),
            ];
            match this.invocation(loaded).call("fetchLyrics", args) {
                Ok(o) => (
                    Ok(o.value
                        .and_then(|v| {
                            results::lyrics(&v, &loaded.manifest.id, &query.title, &query.artist)
                        })
                        .into_iter()
                        .collect()),
                    o.logs,
                ),
                Err(e) => (Err(e), Vec::new()),
            }
        }))
    }

    /// Descarga la portada de un resultado usando los permisos de la extensión que lo dio.
    pub fn fetch_cover(&self, provider_id: &str, url: &str) -> Result<Vec<u8>, String> {
        let state = self.read_state();
        if !state
            .enabled
            .get(provider_id)
            .and_then(Value::as_bool)
            .unwrap_or(false)
        {
            return Err("La extensión está desactivada.".into());
        }
        let loaded = self.load(provider_id, &state)?;
        runtime::download_with(&loaded.manifest, url, self.policy.clone(), MAX_COVER_BYTES)
    }
}
