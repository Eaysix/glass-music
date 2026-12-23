use glass_sync::{models::Pairing, Server, Status};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};
#[derive(Default)]
pub struct Hub(tokio::sync::Mutex<Option<Server>>);
/// Set when the user explicitly chooses to exit from the tray.
#[derive(Default)]
pub struct Quitting(pub AtomicBool);
type Result<T> = std::result::Result<T, String>;
// The choice is remembered here so sharing resumes on its own the next time.
fn marker(app: &AppHandle) -> Result<PathBuf> {
    Ok(app
        .path()
        .app_local_data_dir()
        .map_err(|e| e.to_string())?
        .join("sync")
        .join("enabled"))
}
/// Reopens the connection at launch if the user left it on.
pub async fn restore(app: AppHandle) {
    for attempt in 0..5u64 {
        // Checked every time: the user can turn sharing off while this is retrying.
        if !marker(&app).is_ok_and(|m| m.exists()) {
            return;
        }
        if start(&app).await.is_ok() {
            let _ = app.emit("lan-library-changed", ());
            return;
        }
        tokio::time::sleep(Duration::from_secs(2 + attempt * 2)).await;
    }
}
#[cfg(target_os = "windows")]
fn postpone_sleep() {
    use windows::Win32::System::Power::{SetThreadExecutionState, ES_SYSTEM_REQUIRED};
    // Without ES_CONTINUOUS this only restarts the idle timer; the screen can still turn off.
    unsafe {
        SetThreadExecutionState(ES_SYSTEM_REQUIRED);
    }
}
#[cfg(not(target_os = "windows"))]
fn postpone_sleep() {}
#[tauri::command]
pub async fn lan_status(hub: State<'_, Hub>) -> Result<Option<Status>> {
    hub.0.lock().await.as_ref().map(Server::status).transpose()
}
#[tauri::command]
pub async fn lan_start(app: AppHandle) -> Result<Status> {
    let status = start(&app).await?;
    fs::write(marker(&app)?, b"1").map_err(|e| e.to_string())?;
    Ok(status)
}
async fn start(app: &AppHandle) -> Result<Status> {
    let hub = app.state::<Hub>();
    let mut server = hub.0.lock().await;
    if server.is_none() {
        let root = app.path().app_local_data_dir().map_err(|e| e.to_string())?;
        let events = app.clone();
        let started = Server::start(root.join("library.db"), root, 38473, move || {
            let _ = events.emit("lan-library-changed", ());
        })
        .await?;
        let playback = app.clone();
        started.set_resume_provider(move || {
            let status = playback
                .state::<crate::audio::Player>()
                .command("status".into(), None, None, None)
                .ok()?;
            Some(glass_sync::models::Resume {
                device_id: "pc".into(),
                device_name: "PC".into(),
                track_id: status.track_id?,
                position: status.position,
                updated_at: glass_sync::store::now(),
            })
        });
        started.set_activity(postpone_sleep);
        *server = Some(started);
    }
    server
        .as_ref()
        .ok_or("No se pudo activar la sincronización")?
        .status()
}
#[tauri::command]
pub async fn lan_stop(app: AppHandle, hub: State<'_, Hub>) -> Result<()> {
    let marker = marker(&app)?;
    if marker.exists() {
        fs::remove_file(marker).map_err(|e| e.to_string())?;
    }
    hub.0.lock().await.take();
    Ok(())
}
/// Keeps sharing from the tray when the window closes. Returns false if the app should exit.
#[tauri::command]
pub async fn lan_background(
    app: AppHandle,
    hub: State<'_, Hub>,
    quitting: State<'_, Quitting>,
) -> Result<bool> {
    if quitting.0.load(Ordering::SeqCst)
        || hub.0.lock().await.is_none()
        || app.tray_by_id("main").is_none()
    {
        return Ok(false);
    }
    let window = app
        .get_webview_window("main")
        .ok_or("No existe la ventana principal")?;
    window.hide().map_err(|e| e.to_string())?;
    Ok(true)
}
#[tauri::command]
pub async fn lan_pair(host: String, hub: State<'_, Hub>) -> Result<Pairing> {
    hub.0
        .lock()
        .await
        .as_ref()
        .ok_or("Activa primero la sincronización local")?
        .invitation(&host)
}
#[tauri::command]
pub async fn lan_revoke(id: String, hub: State<'_, Hub>) -> Result<()> {
    hub.0
        .lock()
        .await
        .as_ref()
        .ok_or("Activa primero la sincronización local")?
        .revoke(&id)
}
