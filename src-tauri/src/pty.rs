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

        self.sessions.lock().unwrap().insert(
            id.clone(),
            Session {
                master: pair.master,
                writer,
                killer,
            },
        );

        let exit_code: Arc<Mutex<Option<i32>>> = Arc::new(Mutex::new(None));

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

    pub fn write(&self, id: &str, data: &str) -> Result<(), String> {
        let mut map = self.sessions.lock().unwrap();
        let s = map.get_mut(id).ok_or("no such session")?;
        s.writer
            .write_all(data.as_bytes())
            .and_then(|_| s.writer.flush())
            .map_err(|e| e.to_string())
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
