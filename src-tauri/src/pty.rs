//! Pseudo-terminal sessions: either a local login shell or `ssh <host>`.
//! Output is streamed to the webview over a per-session IPC channel.

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};
use tauri::ipc::Channel;

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "lowercase")]
#[allow(dead_code)]
pub enum PtyEvent {
    Data { data: String, bytes: usize },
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

const INPUT_LIMIT: usize = 4 << 20;
const OUTPUT_LIMIT: usize = 512 << 10;
const INPUT_FULL: &str = "Terminal input queue full";

#[derive(Default)]
struct State {
    master: Option<Box<dyn MasterPty + Send>>,
    input: Option<mpsc::SyncSender<Vec<u8>>>,
    queue: Option<mpsc::Receiver<Vec<u8>>>,
    queued: usize, // includes the writer's current chunk
    outstanding: usize, // sent but not yet parsed by xterm
    cancelled: bool,
    exited: bool,
    spawning: bool,
}

#[derive(Default)]
struct Session {
    state: Mutex<State>,
    changed: Condvar,
}

impl Session {
    fn cancel(&self) {
        let mut s = self.state.lock().unwrap();
        s.cancelled = true;
        s.input = None;
        s.queue = None;
        self.changed.notify_all();
    }

    fn claim(&self) -> Result<(), String> {
        let mut s = self.state.lock().unwrap();
        if s.cancelled || s.spawning || s.master.is_some() || s.exited {
            return Err("session unavailable".into());
        }
        s.spawning = true;
        Ok(())
    }

    fn credit(&self, bytes: usize) -> bool {
        let s = self.state.lock().unwrap();
        let mut s = self.changed.wait_while(s, |s| {
            !s.cancelled && s.outstanding + bytes > OUTPUT_LIMIT
        }).unwrap();
        if s.cancelled {
            return false;
        }
        s.outstanding += bytes;
        true
    }
}

#[derive(Default, Clone)]
pub struct PtyManager {
    sessions: Arc<Mutex<HashMap<String, Arc<Session>>>>,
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
fn ssh_command(host: &str, cwd: Option<&str>, session: &Session) -> CommandBuilder {
    let mut c = CommandBuilder::new("ssh");
    // Detect dead connections quickly (e.g. after the laptop wakes up) so
    // the frontend can reconnect instead of sitting on a frozen session.
    for opt in ["ServerAliveInterval=5", "ServerAliveCountMax=3", "ConnectTimeout=10"] {
        c.arg("-o");
        c.arg(opt);
    }
    // ssh refuses a command line when the config sets RemoteCommand.
    let remote = cwd.and_then(remote_shell_in).filter(|_| !has_remote_command(host, session));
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
fn has_remote_command(host: &str, session: &Session) -> bool {
    let mut cmd = std::process::Command::new("ssh");
    cmd.args(["-G", host])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    probe_config(cmd, Duration::from_secs(3), session)
        .is_none_or(|out| ssh_g_has_remote_command(&String::from_utf8_lossy(&out)))
}

// Drain concurrently: config output can exceed a pipe, and a config helper
// can keep stdout open even after ssh exits. Bound both output and waiting.
fn probe_config(mut cmd: std::process::Command, timeout: Duration, session: &Session) -> Option<Vec<u8>> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }
    let mut child = cmd.stdout(std::process::Stdio::piped()).spawn().ok()?;
    let stdout = child.stdout.take().unwrap();
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let limit = 1 << 20;
        if stdout.take(limit).read_to_end(&mut buf).is_ok() && buf.len() < limit as usize {
            let _ = tx.send(buf);
        }
    });
    let deadline = Instant::now() + timeout;
    let mut output = None;
    while Instant::now() < deadline && !session.state.lock().unwrap().cancelled {
        if output.is_none() {
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(out) => output = Some(out),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        match child.try_wait() {
            Ok(Some(status)) => return output.filter(|_| status.success()),
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    #[cfg(unix)]
    unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL); }
    let _ = child.kill();
    let _ = child.wait();
    None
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
    let mut rest = &buf[..];
    while let Err(e) = std::str::from_utf8(rest) {
        rest = &rest[e.valid_up_to()..];
        let Some(n) = e.error_len() else {
            let end = buf.len() - rest.len();
            let text = String::from_utf8_lossy(&buf[..end]).into_owned();
            buf.drain(..end);
            return text;
        };
        rest = &rest[n..];
    }
    let text = String::from_utf8_lossy(buf).into_owned();
    buf.clear();
    text
}

// Nonblocking duplicates let both workers stop even if a descendant holds
// the slave open. Never block on the portable writer's implicit EOF on drop.
#[cfg(unix)]
fn unix_handles(master: &dyn MasterPty) -> io::Result<(std::fs::File, std::fs::File)> {
    use std::os::fd::BorrowedFd;
    let fd = master.as_raw_fd().ok_or_else(|| io::Error::other("missing pty fd"))?;
    // SAFETY: the borrowed master owns this descriptor throughout this call.
    let reader = unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) < 0 {
            return Err(io::Error::last_os_error());
        }
        std::fs::File::from(BorrowedFd::borrow_raw(fd).try_clone_to_owned()?)
    };
    let writer = reader.try_clone()?;
    Ok((reader, writer))
}

impl Session {
    fn write_input(&self, mut writer: impl Write, queue: mpsc::Receiver<Vec<u8>>) {
        for data in queue {
            let mut remaining = &data[..];
            while !remaining.is_empty() {
                let s = self.state.lock().unwrap();
                if s.cancelled || s.exited { return; }
                drop(s);
                match writer.write(remaining) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Ok(0) | Err(_) => return self.cancel(),
                    Ok(n) => remaining = &remaining[n..],
                }
            }
            self.state.lock().unwrap().queued -= data.len();
        }
    }

    fn read_output(
        &self,
        #[cfg(unix)] mut reader: std::fs::File,
        #[cfg(not(unix))] mut reader: impl Read,
        on_event: &Channel<PtyEvent>,
    ) -> io::Result<()> {
        let mut buf = [0u8; 16 * 1024];
        let mut pending = Vec::new();
        let mut after_exit = 0;
        loop {
            let s = self.state.lock().unwrap();
            if s.cancelled { return Ok(()); }
            let exited = s.exited;
            drop(s);
            // Drain buffered output, not an endless stream from an orphan.
            let n = if after_exit >= OUTPUT_LIMIT {
                0
            } else {
                match reader.read(&mut buf) {
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    #[cfg(unix)]
                    Err(e) if e.raw_os_error() == Some(libc::EIO) => 0, // slave closed
                    #[cfg(unix)]
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        use std::os::fd::AsRawFd;
                        if !exited {
                            let mut fd = libc::pollfd { fd: reader.as_raw_fd(), events: libc::POLLIN, revents: 0 };
                            // SAFETY: fd points to one initialized entry; reader owns its descriptor.
                            if unsafe { libc::poll(&mut fd, 1, 100) } < 0 {
                                let err = io::Error::last_os_error();
                                if err.kind() != io::ErrorKind::Interrupted { return Err(err); }
                            }
                            continue;
                        }
                        0
                    }
                    result => result?,
                }
            };
            if exited { after_exit += n; }
            pending.extend_from_slice(&buf[..n]);
            let data = if n == 0 {
                String::from_utf8_lossy(&pending).into_owned()
            } else {
                decode_utf8(&mut pending)
            };
            let bytes = data.len();
            if bytes > 0 {
                if !self.credit(bytes) { return Ok(()); }
                on_event.send(PtyEvent::Data { data, bytes }).map_err(io::Error::other)?;
            }
            if n == 0 { return Ok(()); }
        }
    }
}

impl PtyManager {
    /// Called before dispatching the blocking spawn. Never recreate an entry
    /// removed by kill/kill_all, even when the worker hasn't started yet.
    pub fn reserve(&self, id: &str) {
        // Accept keystrokes during setup (notably a slow ssh -G). The
        // receiver moves to the writer only once the child has started.
        let (input, queue) = mpsc::sync_channel(4096);
        let session = Arc::new(Session {
            state: Mutex::new(State {
                input: Some(input),
                queue: Some(queue),
                ..State::default()
            }),
            ..Session::default()
        });
        let old = self.sessions.lock().unwrap().insert(id.into(), session);
        if let Some(old) = old { old.cancel(); }
    }

    fn session(&self, id: &str) -> Result<Arc<Session>, String> {
        self.sessions.lock().unwrap().get(id).cloned().ok_or_else(|| "no such session".into())
    }

    fn remove(&self, id: &str, session: &Arc<Session>) {
        let mut map = self.sessions.lock().unwrap();
        if map.get(id).is_some_and(|s| Arc::ptr_eq(s, session)) {
            map.remove(id);
        }
    }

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
        let session = self.session(&id)?;
        session.claim()?;

        let cwd = cwd.filter(|d| !d.is_empty());
        let mut cmd = match &target {
            Target::Local => local_shell(),
            Target::Ssh { host } => ssh_command(host, cwd.as_deref(), &session),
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

        let result = self.start(&id, &session, size, cmd, matches!(target, Target::Local), on_event);
        if result.is_err() {
            session.state.lock().unwrap().spawning = false;
            session.changed.notify_all();
            self.remove(&id, &session);
        }
        result
    }

    fn start(
        &self,
        id: &str,
        session: &Arc<Session>,
        size: PtySize,
        cmd: CommandBuilder,
        local: bool,
        on_event: Channel<PtyEvent>,
    ) -> Result<(), String> {
        let pair = native_pty_system().openpty(size).map_err(|e| format!("openpty failed: {e}"))?;
        #[cfg(unix)]
        let (reader, writer) = unix_handles(&*pair.master).map_err(|e| e.to_string())?;
        #[cfg(not(unix))]
        let (reader, writer) = (
            pair.master.try_clone_reader().map_err(|e| e.to_string())?,
            pair.master.take_writer().map_err(|e| e.to_string())?,
        );
        if session.state.lock().unwrap().cancelled { return Err("session closed".into()); }
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| format!("failed to start process: {e}"))?;
        drop(pair.slave);
        let queue = {
            let mut s = session.state.lock().unwrap();
            if s.cancelled {
                drop(s);
                let _ = child.kill();
                let _ = child.wait();
                return Err("session closed".into());
            }
            s.spawning = false;
            s.master = Some(pair.master);
            s.queue.take().unwrap()
        };

        #[cfg(unix)]
        if let (true, Some(pid)) = (local, child.process_id()) {
            self.watch_foreground(session.clone(), pid, on_event.clone());
        }
        #[cfg(not(unix))]
        let _ = local;
        let s = session.clone();
        std::thread::spawn(move || s.write_input(writer, queue));
        let s = session.clone();
        let channel = on_event.clone();
        let output = std::thread::spawn(move || {
            if s.read_output(reader, &channel).is_err() { s.cancel(); }
        });

        // The sole child owner also handles EOF with a still-live child.
        // portable-pty's actual Child (not clone_killer) escalates HUP to KILL.
        let manager = self.clone();
        let id = id.to_string();
        let session = session.clone();
        std::thread::spawn(move || {
            let mut eof = None;
            let status = loop {
                match child.try_wait() {
                    Ok(Some(status)) => break Ok(status),
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break child.wait(),
                    Ok(None) => {}
                }
                let s = session.state.lock().unwrap();
                let eof_timeout = output.is_finished()
                    && eof.get_or_insert_with(Instant::now).elapsed() >= Duration::from_millis(100);
                if s.cancelled || eof_timeout {
                    drop(s);
                    let _ = child.kill();
                    break child.wait();
                }
                let _ = session.changed.wait_timeout_while(s, Duration::from_millis(50), |s| !s.cancelled).unwrap();
            };
            let master = {
                let mut s = session.state.lock().unwrap();
                s.exited = true;
                s.input = None;
                session.changed.notify_all();
                s.master.take()
            };
            drop(master); // ConPTY needs this to deliver EOF; don't hold any locks
            let _ = output.join(); // still registered for acks until the last Data
            manager.remove(&id, &session);
            let code = status.map(|s| s.exit_code() as i32).unwrap_or(-1);
            let _ = on_event.send(PtyEvent::Exit { code });
        });

        Ok(())
    }

    /// Never block the IPC thread on a frozen terminal. Bound both queued
    /// bytes and the number of allocations for tiny inputs.
    pub fn write(&self, id: &str, data: &[u8]) -> Result<(), String> {
        let session = self.session(id)?;
        let mut s = session.state.lock().unwrap();
        let input = s.input.as_ref().ok_or("session closed")?;
        if data.len() > INPUT_LIMIT - s.queued { return Err(INPUT_FULL.into()); }
        input.try_send(data.to_vec()).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => INPUT_FULL,
            mpsc::TrySendError::Disconnected(_) => "session closed",
        })?;
        s.queued += data.len();
        Ok(())
    }

    pub fn ack(&self, id: &str, bytes: usize) {
        if let Ok(session) = self.session(id) {
            let mut s = session.state.lock().unwrap();
            s.outstanding = s.outstanding.saturating_sub(bytes);
            session.changed.notify_all();
        }
    }

    /// Poll the terminal's foreground process group and report whenever it
    /// changes (shell <-> program), with the process name, and the shell's
    /// working directory. Ends with the session.
    #[cfg(unix)]
    fn watch_foreground(&self, session: Arc<Session>, shell_pid: u32, on_event: Channel<PtyEvent>) {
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
                    let s = session.state.lock().unwrap();
                    if s.cancelled || s.exited { return; }
                    s.master.as_ref().and_then(|m| m.process_group_leader())
                };
                if let Some(cwd) = process_cwd(shell_pid) {
                    if last_cwd.as_deref() != Some(cwd.as_str()) {
                        last_cwd = Some(cwd.clone());
                        if on_event.send(PtyEvent::Cwd { path: cwd }).is_err() {
                            return session.cancel();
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
                    return session.cancel();
                }
            }
        });
    }

    pub fn resize(&self, id: &str, cols: u16, rows: u16) -> Result<(), String> {
        let session = self.session(id)?;
        let s = session.state.lock().unwrap();
        s.master.as_ref().ok_or("session closed")?
            .resize(PtySize {
                rows: rows.max(1),
                cols: cols.max(1),
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| e.to_string())
    }

    pub fn kill(&self, id: &str) {
        let session = self.sessions.lock().unwrap().remove(id);
        if let Some(s) = session { s.cancel(); }
    }

    pub fn kill_all(&self) {
        let sessions = std::mem::take(&mut *self.sessions.lock().unwrap());
        for s in sessions.values() { s.cancel(); }
        // RunEvent::Exit can end the process immediately on return. Give all
        // owners one shared grace period to escalate and reap in parallel.
        let deadline = Instant::now() + Duration::from_millis(500);
        for session in sessions.values() {
            let s = session.state.lock().unwrap();
            let remaining = deadline.saturating_duration_since(Instant::now());
            let _ = session.changed.wait_timeout_while(s, remaining, |s| {
                s.spawning || s.master.is_some()
            }).unwrap();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let ptys = PtyManager::default();
        ptys.reserve("t");
        let s = ptys.session("t").unwrap();
        let mut cmd = CommandBuilder::new("sh");
        cmd.args(["-c", "trap '' HUP; stty raw -echo; printf ready; exec sleep 30"]);
        let (tx, rx) = mpsc::channel();
        let events = Channel::new(move |body| {
            tx.send(body.deserialize::<serde_json::Value>()?).unwrap();
            Ok(())
        });
        ptys.start("t", &s, PtySize::default(), cmd, false, events).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert_eq!(first["data"], "ready");
        assert_eq!(first["bytes"], 5);

        let start = Instant::now();
        let paste = vec![b'x'; 1 << 20];
        ptys.write("t", &paste).unwrap();
        ptys.write("t", b"more").unwrap();
        ptys.resize("t", 100, 30).unwrap();
        assert!(start.elapsed() < Duration::from_secs(1), "took {:?}", start.elapsed());
        assert_eq!(ptys.write("t", &vec![0; INPUT_LIMIT]).unwrap_err(), INPUT_FULL);
        ptys.kill("t");
        assert_eq!(rx.recv_timeout(Duration::from_secs(3)).unwrap()["type"], "exit");
    }

    #[cfg(unix)]
    #[test]
    fn output_larger_than_credit_drains_before_exit_and_finalizes_utf8() {
        let ptys = PtyManager::default();
        ptys.reserve("t");
        let s = ptys.session("t").unwrap();
        let mut cmd = CommandBuilder::new("sh");
        cmd.args(["-c", r"head -c 1048576 /dev/zero | tr '\000' a; printf '\344\275'; exit 42"]);
        let (tx, rx) = mpsc::channel();
        let events = Channel::new(move |body| {
            tx.send(body.deserialize::<serde_json::Value>()?).unwrap();
            Ok(())
        });
        ptys.start("t", &s, PtySize::default(), cmd, false, events).unwrap();
        let mut text = String::new();
        loop {
            let event = rx.recv_timeout(Duration::from_secs(3)).unwrap();
            if event["type"] == "exit" {
                assert_eq!(event["code"], 42);
                break;
            }
            let data = event["data"].as_str().unwrap();
            assert_eq!(event["bytes"], data.len());
            text.push_str(data);
            ptys.ack("t", data.len());
        }
        assert_eq!(text, "a".repeat(1 << 20) + "�");
    }

    #[cfg(unix)]
    #[test]
    fn failed_channel_stops_and_reaps_child() {
        let ptys = PtyManager::default();
        ptys.reserve("t");
        let s = ptys.session("t").unwrap();
        let mut cmd = CommandBuilder::new("sh");
        cmd.args(["-c", "printf data; exec sleep 30"]);
        let (tx, rx) = mpsc::channel();
        let events = Channel::new(move |body| {
            if body.deserialize::<serde_json::Value>()?["type"] == "data" {
                return Err(io::Error::other("channel failed").into());
            }
            tx.send(()).unwrap();
            Ok(())
        });
        ptys.start("t", &s, PtySize::default(), cmd, false, events).unwrap();
        rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(s.state.lock().unwrap().exited);
        assert!(ptys.session("t").is_err());
    }

    #[test]
    fn mixed_invalid_and_split_utf8() {
        let mut b = vec![0xff, b'a', 0xff, 0xe4, 0xbd];
        assert_eq!(decode_utf8(&mut b), "�a�");
        b.push(0xa0);
        assert_eq!(decode_utf8(&mut b), "你");
    }

    #[test]
    fn cancellation_and_late_cleanup() {
        let ptys = PtyManager::default();
        ptys.reserve("id");
        let old = ptys.session("id").unwrap();
        ptys.write("id", b"early input").unwrap();
        ptys.kill_all();
        assert!(old.state.lock().unwrap().queue.is_none());
        assert!(ptys.spawn("id".into(), Target::Local, 80, 24, None, Channel::new(|_| Ok(()))).is_err());
        ptys.reserve("id");
        ptys.remove("id", &old);
        assert!(ptys.session("id").is_ok());
        assert!(!old.credit(1));
    }

    #[test]
    fn output_waits_for_credit_or_cancellation() {
        let ptys = PtyManager::default();
        ptys.reserve("id");
        let s = ptys.session("id").unwrap();
        assert!(s.credit(OUTPUT_LIMIT));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            tx.send(s.credit(1)).unwrap();
            tx.send(s.credit(1)).unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(20)).is_err());
        ptys.ack("id", 1);
        assert!(rx.recv_timeout(Duration::from_secs(1)).unwrap());
        ptys.kill("id");
        assert!(!rx.recv_timeout(Duration::from_secs(1)).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn slow_config_probe_falls_back() {
        let mut cmd = std::process::Command::new("sh");
        cmd.args(["-c", "sleep 10 & wait"]);
        let start = Instant::now();
        assert!(probe_config(cmd, Duration::from_millis(50), &Session::default()).is_none());
        assert!(start.elapsed() < Duration::from_secs(2));
    }
}
