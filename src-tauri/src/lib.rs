mod files;
mod pty;
mod sshconfig;
mod tunnels;

use pty::{PtyEvent, PtyManager, Target};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};
use tauri::{
    ipc::Channel,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, RunEvent, State,
};
use tauri_plugin_opener::OpenerExt;
use tunnels::{TunnelDef, TunnelManager, TunnelsSnapshot};

// ---------------------------------------------------------------------------
// ssh config
// ---------------------------------------------------------------------------

#[tauri::command]
fn list_hosts() -> Vec<sshconfig::HostEntry> {
    sshconfig::list_hosts()
}

#[tauri::command]
fn ssh_config_path() -> Option<String> {
    sshconfig::config_path().map(|p| p.to_string_lossy().into_owned())
}

#[tauri::command]
fn open_ssh_config(app: AppHandle) -> Result<(), String> {
    let config = sshconfig::config_path().ok_or("cannot locate ~/.ssh/config")?;
    let target = if config.exists() {
        config
    } else if let Some(dir) = sshconfig::ssh_dir().filter(|d| d.exists()) {
        dir
    } else {
        return Err("~/.ssh/config does not exist yet".into());
    };
    app.opener()
        .open_path(target.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn platform() -> &'static str {
    std::env::consts::OS
}

// ---------------------------------------------------------------------------
// pty
// ---------------------------------------------------------------------------

#[tauri::command]
fn pty_spawn(
    ptys: State<'_, PtyManager>,
    id: String,
    target: Target,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    on_event: Channel<PtyEvent>,
) -> Result<(), String> {
    ptys.spawn(id, target, cols, rows, cwd, on_event)
}

#[tauri::command]
fn pty_write(ptys: State<'_, PtyManager>, id: String, data: String) -> Result<(), String> {
    ptys.write(&id, data.as_bytes())
}

/// Raw bytes from xterm's onBinary (e.g. legacy mouse reports >= 0x80),
/// which must not be re-encoded as UTF-8.
#[tauri::command]
fn pty_write_binary(ptys: State<'_, PtyManager>, id: String, data: Vec<u8>) -> Result<(), String> {
    ptys.write(&id, &data)
}

#[tauri::command]
fn pty_resize(ptys: State<'_, PtyManager>, id: String, cols: u16, rows: u16) -> Result<(), String> {
    ptys.resize(&id, cols, rows)
}

#[tauri::command]
fn pty_kill(ptys: State<'_, PtyManager>, id: String) {
    ptys.kill(&id)
}

/// Called when the page (re)loads: terminals from a previous page load can
/// no longer be reached, so don't leave their shells running.
#[tauri::command]
fn pty_kill_all(ptys: State<'_, PtyManager>) {
    ptys.kill_all()
}

// ---------------------------------------------------------------------------
// tunnels
// ---------------------------------------------------------------------------

#[tauri::command]
fn tunnels_get(t: State<'_, TunnelManager>) -> TunnelsSnapshot {
    t.snapshot()
}

#[tauri::command]
fn tunnel_upsert(t: State<'_, TunnelManager>, def: TunnelDef) -> Result<TunnelDef, String> {
    t.upsert(def)
}

#[tauri::command]
fn tunnel_delete(t: State<'_, TunnelManager>, id: String) {
    t.delete(&id)
}

#[tauri::command]
fn tunnel_set_enabled(t: State<'_, TunnelManager>, id: String, enabled: bool) {
    t.set_enabled(&id, enabled)
}

#[tauri::command]
fn tunnel_restart(t: State<'_, TunnelManager>, id: String) {
    t.restart(&id)
}

#[tauri::command]
fn tunnel_logs(t: State<'_, TunnelManager>, id: String) -> Vec<String> {
    t.logs(&id)
}

#[tauri::command]
fn tunnel_preview(def: TunnelDef) -> Result<String, String> {
    tunnels::preview(&def)
}

// ---------------------------------------------------------------------------
// tiny key/value file store (session layout, scrollback history)
// ---------------------------------------------------------------------------

fn store_path(app: &AppHandle, name: &str) -> Result<PathBuf, String> {
    let ok = !name.is_empty()
        && !name.contains("..")
        && !name.starts_with('/')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/'));
    if !ok {
        return Err(format!("invalid store key: {name}"));
    }
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(dir.join("store").join(name))
}

#[tauri::command]
fn store_read(app: AppHandle, name: String) -> Result<Option<String>, String> {
    let p = store_path(&app, &name)?;
    Ok(std::fs::read_to_string(p).ok())
}

#[tauri::command]
fn store_write(app: AppHandle, name: String, content: String) -> Result<(), String> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    let p = store_path(&app, &name)?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = p.with_extension(format!("{}.{seq}.tmp", std::process::id()));
    std::fs::write(&tmp, content).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&tmp, &p) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

#[tauri::command]
fn store_remove(app: AppHandle, name: String) -> Result<(), String> {
    let p = store_path(&app, &name)?;
    let _ = std::fs::remove_file(p);
    Ok(())
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

/// GUI apps on macOS (and some Linux launchers) get a minimal PATH. Pull the
/// user's login-shell PATH so tools like autossh/cloudflared are found.
#[cfg(unix)]
fn fix_path_env() {
    use std::process::{Command, Stdio};
    let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
    let child = Command::new(shell)
        .args(["-l", "-c", "printf '__SSHY__%s__SSHY__' \"$PATH\""])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else { return };
    let deadline = Instant::now() + Duration::from_secs(3);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(30)),
            _ => {
                let _ = child.kill();
                return;
            }
        }
    }
    if let Ok(out) = child.wait_with_output() {
        let text = String::from_utf8_lossy(&out.stdout);
        let path = text.split("__SSHY__").nth(1).unwrap_or("").trim().to_string();
        if !path.is_empty() {
            std::env::set_var("PATH", path);
        }
    }
}

#[cfg(not(unix))]
fn fix_path_env() {}

/// Detect system sleep/resume by noticing that far more time passed than a
/// short sleep should take (the process is frozen while suspended).
fn spawn_wake_detector(app: AppHandle) {
    std::thread::spawn(move || {
        const TICK: Duration = Duration::from_secs(5);
        let mut last_wall = SystemTime::now();
        let mut last_mono = Instant::now();
        loop {
            std::thread::sleep(TICK);
            let wall = SystemTime::now()
                .duration_since(last_wall)
                .unwrap_or_default();
            let mono = last_mono.elapsed();
            if wall.max(mono) > TICK + Duration::from_secs(10) {
                if let Some(t) = app.try_state::<TunnelManager>() {
                    t.on_resume();
                }
                if let Some(f) = app.try_state::<files::Files>() {
                    f.on_resume();
                }
                let _ = app.emit("system-resumed", wall.max(mono).as_secs());
            }
            last_wall = SystemTime::now();
            last_mono = Instant::now();
        }
    });
}

fn show_main_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
    }
}

fn setup_tray(app: &tauri::App) -> tauri::Result<()> {
    let show = MenuItem::with_id(app, "show", "Show sshy", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", "Quit sshy", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&show, &quit])?;
    let mut builder = TrayIconBuilder::with_id("main")
        .menu(&menu)
        .tooltip("sshy")
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    fix_path_env();

    let app = tauri::Builder::default()
        // Must be the first plugin. A second launch (e.g. from the launcher while
        // sshy runs in the tray) would otherwise take the running tunnels for
        // orphans and kill them; instead it just brings this window back.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| {
            show_main_window(app)
        }))
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .plugin(tauri_plugin_dialog::init())
        .manage(PtyManager::default())
        .setup(|app| {
            let dir = app.path().app_config_dir()?;
            let tunnels = TunnelManager::new(app.handle().clone(), dir.join("tunnels.json"));
            tunnels.start_enabled();
            app.manage(tunnels);
            app.manage(files::Files::new(app.path().app_cache_dir().ok()));
            let _ = setup_tray(app);
            spawn_wake_detector(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            list_hosts,
            ssh_config_path,
            open_ssh_config,
            platform,
            pty_spawn,
            pty_write,
            pty_write_binary,
            pty_resize,
            pty_kill,
            pty_kill_all,
            tunnels_get,
            tunnel_upsert,
            tunnel_delete,
            tunnel_set_enabled,
            tunnel_restart,
            tunnel_logs,
            tunnel_preview,
            store_read,
            store_write,
            store_remove,
            files::files_home,
            files::files_visible,
            files::files_list,
            files::files_stat,
            files::files_stat_many,
            files::files_exists,
            files::files_mkdir,
            files::files_read,
            files::files_raw,
            files::files_open_local,
            files::files_transfer,
            files::files_cancel,
            files::files_find,
            files::files_search,
            files::git_status,
            files::git_diff,
            files::git_log,
        ])
        .build(tauri::generate_context!())
        .expect("error while building sshy");

    app.run(|handle, event| match event {
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } => {
            show_main_window(handle);
        }
        RunEvent::Exit => {
            if let Some(t) = handle.try_state::<TunnelManager>() {
                t.shutdown();
            }
            if let Some(p) = handle.try_state::<PtyManager>() {
                p.kill_all();
            }
            if let Some(f) = handle.try_state::<files::Files>() {
                f.shutdown();
            }
        }
        _ => {}
    });
}
