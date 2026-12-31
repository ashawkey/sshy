mod files;
mod pty;
mod sshconfig;
mod tunnels;

use pty::{PtyEvent, PtyManager, Target};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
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

async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn list_hosts() -> Result<Vec<sshconfig::HostEntry>, String> {
    blocking(|| Ok(sshconfig::list_hosts())).await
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

// Reserve the id on the IPC thread, before dispatching async work. Otherwise a
// close or WebView reload could run before the first poll of the spawn future.
#[tauri::command]
fn pty_reserve(ptys: State<'_, PtyManager>, id: String) {
    ptys.reserve(&id);
}

#[tauri::command]
async fn pty_spawn(
    ptys: State<'_, PtyManager>,
    id: String,
    target: Target,
    cols: u16,
    rows: u16,
    cwd: Option<String>,
    on_event: Channel<PtyEvent>,
) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    blocking(move || ptys.spawn(id, target, cols, rows, cwd, on_event)).await
}

#[tauri::command]
fn pty_ack(ptys: State<'_, PtyManager>, id: String, bytes: usize) {
    ptys.ack(&id, bytes);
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
async fn pty_kill_all(ptys: State<'_, PtyManager>) -> Result<(), String> {
    let ptys = ptys.inner().clone();
    blocking(move || {
        ptys.kill_all();
        Ok(())
    }).await
}

// ---------------------------------------------------------------------------
// tunnels
// ---------------------------------------------------------------------------

#[tauri::command]
async fn tunnels_get(t: State<'_, TunnelManager>) -> Result<TunnelsSnapshot, String> {
    let t = t.inner().clone();
    blocking(move || Ok(t.snapshot())).await
}

#[tauri::command]
async fn tunnel_upsert(t: State<'_, TunnelManager>, def: TunnelDef) -> Result<TunnelDef, String> {
    let t = t.inner().clone();
    blocking(move || t.upsert(def)).await
}

#[tauri::command]
async fn tunnel_delete(t: State<'_, TunnelManager>, id: String) -> Result<(), String> {
    let t = t.inner().clone();
    blocking(move || t.delete(&id)).await
}

#[tauri::command]
async fn tunnel_set_enabled(t: State<'_, TunnelManager>, id: String, enabled: bool) -> Result<(), String> {
    let t = t.inner().clone();
    blocking(move || t.set_enabled(&id, enabled)).await
}

#[tauri::command]
async fn tunnel_restart(t: State<'_, TunnelManager>, id: String) -> Result<(), String> {
    let t = t.inner().clone();
    blocking(move || {
        t.restart(&id);
        Ok(())
    }).await
}

#[tauri::command]
async fn tunnel_logs(t: State<'_, TunnelManager>, id: String) -> Result<Vec<String>, String> {
    let t = t.inner().clone();
    blocking(move || Ok(t.logs(&id))).await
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
async fn store_read(app: AppHandle, name: String) -> Result<Option<String>, String> {
    let p = store_path(&app, &name)?;
    blocking(move || match std::fs::read_to_string(p) {
        Ok(text) => Ok(Some(text)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }).await
}

#[tauri::command]
async fn store_write(app: AppHandle, name: String, content: String) -> Result<(), String> {
    let p = store_path(&app, &name)?;
    blocking(move || write_store_file(p, content)).await
}

fn write_store_file(p: PathBuf, content: String) -> Result<(), String> {
    static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = p.with_extension(format!("{}.{seq}.tmp", std::process::id()));
    if let Err(e) = std::fs::write(&tmp, content).and_then(|_| std::fs::rename(&tmp, &p)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

#[tauri::command]
async fn store_remove(app: AppHandle, name: String) -> Result<(), String> {
    let p = store_path(&app, &name)?;
    blocking(move || match std::fs::remove_file(p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }).await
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
    // Drain while the shell runs. A background job from a profile can inherit
    // stdout, so stop when the shell exits rather than waiting for pipe EOF.
    use std::io::Read;
    use std::os::fd::AsRawFd;
    let mut pipe = child.stdout.take().unwrap();
    let mut output = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(3);
    // SAFETY: pipe owns this freshly created, read-only file descriptor.
    if unsafe { libc::fcntl(pipe.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } != -1 {
        let mut chunk = [0; 8192];
        while Instant::now() < deadline && output.len() < 1024 * 1024 {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => output.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    if child.try_wait().ok().flatten().is_some() {
                        let _ = pipe.take(1024 * 1024).read_to_end(&mut output);
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(15));
                }
                Err(_) => break,
            }
        }
    }
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    let text = String::from_utf8_lossy(&output);
    if let Some((_, rest)) = text.split_once("__SSHY__") {
        if let Some((path, _)) = rest.split_once("__SSHY__") {
            if !path.trim().is_empty() {
                std::env::set_var("PATH", path.trim());
            }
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

// Tray Quit goes through the same close request as the title bar so the
// webview can flush its layout and scrollback, even when the window is hidden.
static QUITTING: AtomicBool = AtomicBool::new(false);

#[tauri::command]
fn quit_requested() -> bool {
    QUITTING.load(Ordering::SeqCst)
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
            "quit" => {
                QUITTING.store(true, Ordering::SeqCst);
                if !app.get_webview_window("main").is_some_and(|w| w.close().is_ok()) {
                    app.exit(0);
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
            quit_requested,
            pty_reserve,
            pty_spawn,
            pty_ack,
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
            files::files_cancel_search,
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
