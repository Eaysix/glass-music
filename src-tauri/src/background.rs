//! Tray icon and single-instance guard: the window can close while phones keep listening.
use crate::lan::Quitting;
use std::{
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    sync::atomic::Ordering,
    time::Duration,
};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Manager,
};
const PORT: u16 = 38474;
const HELLO: &[u8] = b"glass-music-show";

pub fn show(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
}
/// Returns true if another copy is already running; that copy shows its window.
fn wake(address: SocketAddr) -> bool {
    let timeout = Duration::from_millis(700);
    let Ok(mut stream) = TcpStream::connect_timeout(&address, timeout) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let mut answer = [0u8; HELLO.len()];
    stream.write_all(HELLO).is_ok() && stream.read_exact(&mut answer).is_ok() && answer == HELLO
}
/// Loopback only: it can do nothing but bring the existing window to the front.
pub fn claim() -> Option<TcpListener> {
    let address = SocketAddr::from((Ipv4Addr::LOCALHOST, PORT));
    match TcpListener::bind(address) {
        Ok(listener) => Some(listener),
        Err(_) if wake(address) => std::process::exit(0),
        Err(_) => None,
    }
}
pub fn listen(app: AppHandle, listener: TcpListener) {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(500)));
            let mut hello = [0u8; HELLO.len()];
            if stream.read_exact(&mut hello).is_ok() && hello == HELLO {
                let _ = stream.write_all(HELLO);
                show(&app);
            }
        }
    });
}
pub fn tray(app: &AppHandle) -> tauri::Result<()> {
    let open = MenuItem::with_id(app, "open", "Abrir Glass Music", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Salir", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    let mut tray = TrayIconBuilder::with_id("main")
        .tooltip("Glass Music")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open" => show(app),
            "quit" => {
                app.state::<Quitting>().0.store(true, Ordering::SeqCst);
                // The interface saves the queue and position before the window is destroyed.
                match app.get_webview_window("main") {
                    Some(window) => {
                        let _ = window.close();
                    }
                    None => app.exit(0),
                }
            }
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        tray = tray.icon(icon.clone());
    }
    tray.build(app)?;
    Ok(())
}
