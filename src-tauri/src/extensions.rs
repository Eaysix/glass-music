//! Comandos de Tauri para las extensiones de metadatos y letras.
//! Todo se ejecuta fuera del hilo principal y solo cuando el usuario lo pide.

use crate::Result;
use glass_extensions::{
    Installed, Listing, LyricsCandidate, Manager, MetadataCandidate, Preview, Search, TrackQuery,
};
use serde_json::{Map, Value};
use std::{path::PathBuf, sync::Arc};
use tauri::{Manager as _, State};

pub struct Extensions(Arc<Manager>);

impl Extensions {
    pub fn new(root: PathBuf) -> Self {
        Self(Arc::new(Manager::new(
            root.join("extensions"),
            root.join("extension_data"),
        )))
    }
}

async fn blocking<T: Send + 'static>(
    state: &State<'_, Extensions>,
    work: impl FnOnce(&Manager) -> Result<T> + Send + 'static,
) -> Result<T> {
    let manager = state.0.clone();
    tauri::async_runtime::spawn_blocking(move || work(&manager))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn extensions_list(state: State<'_, Extensions>) -> Result<Listing> {
    blocking(&state, |m| Ok(m.list())).await
}

#[tauri::command]
pub async fn extensions_inspect(path: String, state: State<'_, Extensions>) -> Result<Preview> {
    blocking(&state, move |m| m.inspect(&PathBuf::from(path))).await
}

#[tauri::command]
pub async fn extensions_install(
    path: String,
    sha256: String,
    state: State<'_, Extensions>,
) -> Result<Installed> {
    blocking(&state, move |m| m.install(&PathBuf::from(path), &sha256)).await
}

#[tauri::command]
pub async fn extensions_set_enabled(
    id: String,
    enabled: bool,
    state: State<'_, Extensions>,
) -> Result<()> {
    blocking(&state, move |m| m.set_enabled(&id, enabled)).await
}

#[tauri::command]
pub async fn extensions_save_settings(
    id: String,
    values: Map<String, Value>,
    state: State<'_, Extensions>,
) -> Result<Map<String, Value>> {
    blocking(&state, move |m| m.save_settings(&id, values)).await
}

#[tauri::command]
pub async fn extensions_remove(id: String, state: State<'_, Extensions>) -> Result<()> {
    blocking(&state, move |m| m.remove(&id)).await
}

#[tauri::command]
pub async fn extensions_search_metadata(
    query: TrackQuery,
    provider: Option<String>,
    state: State<'_, Extensions>,
) -> Result<Search<MetadataCandidate>> {
    blocking(&state, move |m| {
        m.search_metadata(&query, provider.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn extensions_search_lyrics(
    query: TrackQuery,
    provider: Option<String>,
    state: State<'_, Extensions>,
) -> Result<Search<LyricsCandidate>> {
    blocking(&state, move |m| {
        m.search_lyrics(&query, provider.as_deref())
    })
    .await
}

/// Descarga la portada elegida y la guarda reducida en la caché local de portadas.
#[tauri::command]
pub async fn extensions_fetch_cover(
    provider: String,
    url: String,
    app: tauri::AppHandle,
    state: State<'_, Extensions>,
) -> Result<String> {
    let covers = app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?
        .join("covers");
    blocking(&state, move |m| {
        let bytes = m.fetch_cover(&provider, &url)?;
        crate::thumbnail(&bytes, &covers)
    })
    .await
}
