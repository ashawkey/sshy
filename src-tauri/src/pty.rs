//! Pseudo-terminal sessions: either a local login shell or `ssh <host>`.
//! Output is streamed to the webview over a per-session IPC channel.

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{mpsc, Arc, Mutex};
use tauri::ipc::Channel;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
#[allow(dead_code)]
pub enum PtyEvent {
    Data { data: String },
    Exit { code: i32 },
    /// The terminal's foreground process: whether it is a program other than
    /// the login shell, and its name (like VS Code's terminal titles). Local
    /// shells on Unix only; over ssh the remote side is invisible.
    Foreground { busy: bool, name: Option<String> },
    /// The login shell's working directory (local shells on Linux/macOS), so
    /// a restored tab can start there again.
    Cwd { path: String },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    Local,
    Ssh { host: String },
}

struct Session {
    master: Box<dyn MasterPty + Send>,
    /// Input for the session's writer thread. Writing to a pty blocks when the
    /// program doesn't read (e.g. a big paste into a frozen ssh session), so it
    /// never happens under the sessions lock or on the IPC thread.
    input: mpsc::Sender<Vec<u8>>,
    killer: Box<dyn ChildKiller + Send + Sync>,
}

#[derive(Default, Clone)]
pub struct PtyManager {
    sessions: Arc<Mutex<HashMap<String, Session>>>,
}

fn find_in_path(exe: &str) -> bool {
    std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).any(|d| d.join(exe).is_file()))
        .unwrap_or(false)
}

fn local_shell() -> CommandBuilder {
    #[cfg(windows)]
    {
        let exe = if find_in_path("pwsh.exe") {
            "pwsh.exe"
        } else {
            "powershell.exe"
        };
        let mut c = CommandBuilder::new(exe);
        c.arg("-NoLogo");
        c
    }
    #[cfg(not(windows))]
    {
        let _ = find_in_path; // only used on Windows
        let shell = std::env::var("SHELL").unwrap_or_else(|_| {
            if cfg!(target_os = "macos") {
                "/bin/zsh".into()
            } else {
                "/bin/bash".into()
            }
        });
        let mut c = CommandBuilder::new(shell);
        c.arg("-l");
        c
    }
}

/// `ssh <host>`, optionally starting the remote login shell in `cwd`.
fn ssh_command(host: &str, cwd: Option<&str>) -> CommandBuilder {
    let mut c = CommandBuilder::new("ssh");
    // Detect dead connections quickly (e.g. after the laptop wakes up) so
    // the frontend can reconnect instead of sitting on a frozen session.
    for opt in ["ServerAliveInterval=5", "ServerAliveCountMax=3", "ConnectTimeout=10"] {
        c.arg("-o");
        c.arg(opt);
    }
    // ssh refuses a command line when the config sets RemoteCommand.
    let remote = cwd.and_then(remote_shell_in).filter(|_| !has_remote_command(host));
    if remote.is_some() {
        c.arg("-t"); // a command alone gets no tty
    }
    c.arg(host);
    if let Some(r) = remote {
        c.arg(r);
    }
    c
}

/// Quote for a POSIX shell (also valid in fish).
fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Remote command that runs the login shell in `dir`, a directory read from
/// the prompt (absolute or `~/…`). None for home or anything else. If the
/// directory is gone, `cd` complains and the shell starts in home. Kept to
/// syntax that sh, bash, zsh, fish and csh all accept.
fn remote_shell_in(dir: &str) -> Option<String> {
    let path = if let Some(rest) = dir.strip_prefix("~/") {
        if rest.trim_end_matches('/').is_empty() {
            return None;
        }
        format!("~/{}", sh_quote(rest))
    } else if dir.starts_with('/') {
        sh_quote(dir)
    } else {
        return None;
    };
    Some(format!("cd {path}; exec \"$SHELL\" -l"))
}

/// Resolve a saved local working directory (expanding leading `~`), returning
/// it only if it still exists as a directory.
fn resolve_local_dir(dir: &str) -> Option<std::path::PathBuf> {
    let path = if dir == "~" {
        dirs::home_dir()?
    } else if let Some(rest) = dir.strip_prefix("~/").or_else(|| dir.strip_prefix("~\\")) {
        dirs::home_dir()?.join(rest)
    } else {
        std::path::PathBuf::from(dir)
    };
    path.is_dir().then_some(path)
}

/// Parse `ssh -G` output to see if a non-`none` RemoteCommand is configured.
fn ssh_g_has_remote_command(stdout: &str) -> bool {
    stdout.lines().any(|l| {
        l.strip_prefix("remotecommand ")
            .map(str::trim)
            .is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"))
    })
}

/// Whether the ssh config gives `host` a RemoteCommand (or can't be read).
fn has_remote_command(host: &str) -> bool {
    let mut cmd = std::process::Command::new("ssh");
    cmd.args(["-G", host])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    match cmd.output() {
        Ok(out) if out.status.success() => {
            ssh_g_has_remote_command(&String::from_utf8_lossy(&out.stdout))
        }
        _ => true,
    }
}

/// Working directory of a process.
#[cfg(target_os = "linux")]
fn process_cwd(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd"))
        .ok()?
        .into_os_string()
        .into_string()
        .ok()
}

#[cfg(target_os = "macos")]
fn process_cwd(pid: u32) -> Option<String> {
    let mut info: libc::proc_vnodepathinfo = unsafe { std::mem::zeroed() };
    let size = std::mem::size_of::<libc::proc_vnodepathinfo>() as libc::c_int;
    let n = unsafe {
        libc::proc_pidinfo(
            pid as libc::c_int,
            libc::PROC_PIDVNODEPATHINFO,
            0,
            &mut info as *mut _ as *mut libc::c_void,
            size,
        )
    };
    if n != size {
        return None;
    }
    let raw = &info.pvi_cdir.vip_path;
    let bytes = unsafe {
        std::slice::from_raw_parts(raw.as_ptr() as *const u8, std::mem::size_of_val(raw))
    };
    let end = bytes.iter().position(|&b| b == 0)?;
    let path = std::str::from_utf8(&bytes[..end]).ok()?;
    (!path.is_empty()).then(|| path.to_string())
}

#[cfg(all(unix, not(any(target_os = "linux", target_os = "macos"))))]
fn process_cwd(_pid: u32) -> Option<String> {
    None
}

/// Short name of a process (e.g. "zsh", "python3"), for tab titles.
#[cfg(unix)]
fn process_name(pid: i32) -> Option<String> {
    if pid <= 0 {
        return None;
    }
    #[cfg(target_os = "linux")]
    let raw = std::fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    #[cfg(not(target_os = "linux"))]
    let raw = {
        let out = std::process::Command::new("ps")
            .args(["-o", "comm=", "-p", &pid.to_string()])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).into_owned()
    };
    let name = raw.trim();
    // macOS `ps` prints a path; login shells may be shown as "-zsh".
    let name = name.rsplit('/').next().unwrap_or(name).trim_start_matches('-');
    (!name.is_empty()).then(|| name.to_string())
}

/// Decode as much valid UTF-8 as possible, keeping an incomplete trailing
/// sequence in `buf` for the next read.
fn decode_utf8(buf: &mut Vec<u8>) -> String {
    match std::str::from_utf8(buf) {
        Ok(s) => {
            let s = s.to_owned();
            buf.clear();
            s
        }
        Err(e) if e.error_len().is_none() => {
            let valid = e.valid_up_to();
            let s = String::from_utf8_lossy(&buf[..valid]).into_owned();
            buf.drain(..valid);
            s
        }
        Err(_) => {
            let s = String::from_utf8_lossy(buf).into_owned();
            buf.clear();
            s
        }
    }
}

impl PtyManager {
    pub fn spawn(
        &self,
        id: String,
        target: Target,
        cols: u16,
        rows: u16,
        cwd: Option<String>,
        on_event: Channel<PtyEvent>,
    ) -> Result<(), String> {
        let size = PtySize {
            rows: rows.max(1),
            cols: cols.max(1),
            pixel_width: 0,
            pixel_height: 0,
        };
        let pair = native_pty_system()
            .openpty(size)
            .map_err(|e| format!("openpty failed: {e}"))?;

        let cwd = cwd.filter(|d| !d.is_empty());
        let mut cmd = match &target {
            Target::Local => local_shell(),
            Target::Ssh { host } => ssh_command(host, cwd.as_deref()),
        };
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        // A local shell starts in its previous directory if it still exists.
        let local_dir = cwd
            .as_deref()
            .filter(|_| matches!(target, Target::Local))
            .and_then(resolve_local_dir);
        if let Some(dir) = local_dir.or_else(dirs::home_dir) {
            cmd.cwd(dir);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("failed to start process: {e}"))?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let killer = child.clone_killer();
        let shell_pid = child.process_id();

        // In order, one chunk at a time; ends when the session is dropped or
        // the pty is gone.
        let (input, queue) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for data in queue {
                if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                    break;
                }
            }
        });

        self.sessions.lock().unwrap().insert(
            id.clone(),
            Session {
                master: pair.master,
                input,
                killer,
            },
        );

        let exit_code: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));

        #[cfg(unix)]
        if matches!(target, Target::Local) {
            if let Some(shell_pid) = shell_pid {
                self.watch_foreground(id.clone(), shell_pid, on_event.clone());
            }
        }
        #[cfg(not(unix))]
        let _ = shell_pid;

        // Wait for the child; once it exits drop the master so the reader
        // sees EOF (needed on Windows/ConPTY).
        {
            let sessions = self.sessions.clone();
            let exit_code = exit_code.clone();
            let id = id.clone();
            std::thread::spawn(move || {
                let code = child.wait().map(|s| s.exit_code() as i32).unwrap_or(-1);
                *exit_code.lock().unwrap() = Some(code);
                std::thread::sleep(std::time::Duration::from_millis(50));
                sessions.lock().unwrap().remove(&id);
            });
        }

        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            let mut pending: Vec<u8> = Vec::new();
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        pending.extend_from_slice(&buf[..n]);
                        let s = decode_utf8(&mut pending);
                        if !s.is_empty() && on_event.send(PtyEvent::Data { data: s }).is_err() {
                            break;
                        }
                    }
                }
            }
            // Give the wait thread a moment to record the exit status.
            let mut code = None;
            for _ in 0..40 {
                code = *exit_code.lock().unwrap();
                if code.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            let _ = on_event.send(PtyEvent::Exit {
                code: code.unwrap_or(-1),
            });
        });

        Ok(())
    }

    /// Queue input for the session (never blocks; see `Session::input`).
    pub fn write(&self, id: &str, data: &[u8]) -> Result<(), String> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(id).ok_or("no such session")?;
        s.input.send(data.to_vec()).map_err(|_| "session closed".to_string())
    }

    /// Poll the terminal's foreground process group and report whenever it
    /// changes (shell <-> program), with the process name, and the shell's
    /// working directory. Ends with the session.
    #[cfg(unix)]
    fn watch_foreground(&self, id: String, shell_pid: u32, on_event: Channel<PtyEvent>) {
        let sessions = self.sessions.clone();
        std::thread::spawn(move || {
            let mut last: Option<(i32, Option<String>)> = None;
            let mut last_cwd: Option<String> = None;
            // Polls since the foreground group last changed. A process keeps
            // its pid across fork -> exec, so its name is re-read a few times
            // (right after fork it still carries our own name).
            let mut fresh = 0u32;
            loop {
                std::thread::sleep(std::time::Duration::from_millis(400));
                let leader = {
                    let map = sessions.lock().unwrap();
                    match map.get(&id) {
                        Some(s) => s.master.process_group_leader(),
                        None => return,
                    }
                };
                if let Some(cwd) = process_cwd(shell_pid) {
                    if last_cwd.as_deref() != Some(cwd.as_str()) {
                        last_cwd = Some(cwd.clone());
                        if on_event.send(PtyEvent::Cwd { path: cwd }).is_err() {
                            return;
                        }
                    }
                }
                let Some(pg) = leader else { continue };
                let changed = last.as_ref().map(|(p, _)| *p) != Some(pg);
                if changed {
                    fresh = 0;
                }
                if !changed && fresh >= 3 {
                    continue;
                }
                fresh += 1;
                let name = process_name(pg);
                if last.as_ref() == Some(&(pg, name.clone())) {
                    continue;
                }
                last = Some((pg, name.clone()));
                let busy = pg as u32 != shell_pid;
                if on_event.send(PtyEvent::Foreground { busy, name }).is_err() {
                    return;
                }
            }
        });
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let map = self.sessions.lock().unwrap();
        let s = map.get(id).ok_or("no such session")?;
        s.master
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())
    }

    pub fn kill(&self, id: &str) {
        if let Some(mut s) = self.sessions.lock().unwrap().remove(id) {
            let _ = s.killer.kill();
        }
    }

    pub fn kill_all(&self) {
        let mut map = self.sessions.lock().unwrap();
        for (_, mut s) in map.drain() {
            let _ = s.killer.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{decode_utf8, remote_shell_in, resolve_local_dir, ssh_g_has_remote_command};

    #[test]
    fn detects_remote_command() {
        assert!(!ssh_g_has_remote_command("user alice\nremotecommand none\nport 22\n"));
        assert!(!ssh_g_has_remote_command("user alice\nremotecommand NONE\n"));
        assert!(!ssh_g_has_remote_command("user alice\nport 22\n"));
        assert!(ssh_g_has_remote_command("user alice\nremotecommand tmux attach\n"));
    }

    #[test]
    fn resolves_local_dir() {
        let me = std::env::current_dir().unwrap();
        assert_eq!(resolve_local_dir(me.to_str().unwrap()), Some(me));
        assert_eq!(resolve_local_dir("~"), dirs::home_dir().filter(|p| p.is_dir()));
        assert_eq!(resolve_local_dir("/definitely/does/not/exist/sshy-test"), None);
    }

    #[test]
    fn remote_shell_in_dir() {
        let tail = "; exec \"$SHELL\" -l";
        assert_eq!(remote_shell_in("~/proj").unwrap(), format!("cd ~/'proj'{tail}"));
        assert_eq!(remote_shell_in("/srv/it's").unwrap(), format!("cd '/srv/it'\\''s'{tail}"));
        assert_eq!(remote_shell_in("~"), None);
        assert_eq!(remote_shell_in("~/"), None);
        assert_eq!(remote_shell_in("~bob/x"), None);
        assert_eq!(remote_shell_in("proj"), None);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn reads_own_cwd() {
        let me = std::env::current_dir().unwrap();
        let cwd = super::process_cwd(std::process::id()).unwrap();
        assert_eq!(std::path::Path::new(&cwd), me);
    }

    #[test]
    fn keeps_incomplete_sequence() {
        let mut b = vec![b'a', 0xE4, 0xBD];
        assert_eq!(decode_utf8(&mut b), "a");
        assert_eq!(b, vec![0xE4, 0xBD]);
        b.push(0xA0);
        assert_eq!(decode_utf8(&mut b), "你");
        assert!(b.is_empty());
    }

    /// A program that never reads its input must not block writes (a big
    /// paste into a frozen session) or other calls on the manager.
    #[cfg(unix)]
    #[test]
    fn write_to_unread_pty_does_not_block() {
        use super::{PtyManager, Session};
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        use std::time::{Duration, Instant};

        let pair = native_pty_system()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let mut sleep = CommandBuilder::new("sleep");
        sleep.arg("30");
        let mut child = pair.slave.spawn_command(sleep).unwrap();
        drop(pair.slave);
        let mut writer = pair.master.take_writer().unwrap();
        let (input, queue) = std::sync::mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for data in queue {
                if std::io::Write::write_all(&mut writer, &data).is_err() {
                    break;
                }
            }
        });
        let ptys = PtyManager::default();
        let killer = child.clone_killer();
        ptys.sessions
            .lock()
            .unwrap()
            .insert("t".into(), Session { master: pair.master, input, killer });

        let start = Instant::now();
        let paste = vec![b'x'; 1 << 20];
        ptys.write("t", &paste).unwrap();
        ptys.write("t", b"more").unwrap();
        ptys.resize("t", 100, 30).unwrap();
        assert!(start.elapsed() < Duration::from_secs(1), "took {:?}", start.elapsed());
        ptys.kill("t");
        let _ = child.wait();
    }
}
