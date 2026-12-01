//! Pseudo-terminal sessions: either a local login shell or `ssh <host>`.
//! Output is streamed to the webview over a per-session IPC channel.

use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use tauri::ipc::Channel;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum PtyEvent {
    Data { data: String },
    Exit { code: i32 },
    /// The terminal's foreground process: whether it is a program other than
    /// the login shell, and its name (like VS Code's terminal titles). Local
    /// shells on Unix only; over ssh the remote side is invisible.
    Foreground { busy: bool, name: Option<String> },
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Target {
    Local,
    Ssh { host: String },
}

struct Session {
    master: Box<dyn MasterPty + Send>,
    writer: Box<dyn Write + Send>,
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

fn ssh_command(host: &str) -> CommandBuilder {
    let mut c = CommandBuilder::new("ssh");
    // Detect dead connections quickly (e.g. after the laptop wakes up) so
    // the frontend can reconnect instead of sitting on a frozen session.
    for opt in ["ServerAliveInterval=5", "ServerAliveCountMax=3", "ConnectTimeout=10"] {
        c.arg("-o");
        c.arg(opt);
    }
    c.arg(host);
    c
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

        let mut cmd = match &target {
            Target::Local => local_shell(),
            Target::Ssh { host } => ssh_command(host),
        };
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        if let Some(home) = dirs::home_dir() {
            cmd.cwd(home);
        }

        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| format!("failed to start process: {e}"))?;
        drop(pair.slave);

        let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        let killer = child.clone_killer();
        let shell_pid = child.process_id();

        self.sessions.lock().unwrap().insert(
            id.clone(),
            Session {
                master: pair.master,
                writer,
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

    pub fn write(&self, id: &str, data: &[u8]) -> Result<(), String> {
        let mut map = self.sessions.lock().unwrap();
        let s = map.get_mut(id).ok_or("no such session")?;
        s.writer
            .write_all(data)
            .and_then(|_| s.writer.flush())
            .map_err(|e| e.to_string())
    }

    /// Poll the terminal's foreground process group and report whenever it
    /// changes (shell <-> program), with the process name. Ends with the session.
    #[cfg(unix)]
    fn watch_foreground(&self, id: String, shell_pid: u32, on_event: Channel<PtyEvent>) {
        let sessions = self.sessions.clone();
        std::thread::spawn(move || {
            let mut last: Option<(i32, Option<String>)> = None;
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
    use super::decode_utf8;

    #[test]
    fn keeps_incomplete_sequence() {
        let mut b = vec![b'a', 0xE4, 0xBD];
        assert_eq!(decode_utf8(&mut b), "a");
        assert_eq!(b, vec![0xE4, 0xBD]);
        b.push(0xA0);
        assert_eq!(decode_utf8(&mut b), "你");
        assert!(b.is_empty());
    }
}
