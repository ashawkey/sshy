//! One file-system interface over this computer (std::fs, local processes)
//! and ssh hosts (SFTP through `ssh -s <host> sftp`, commands through
//! `ssh <host> <command>`). Remote connections are opened lazily, share an
//! ssh ControlMaster, and are closed when the file browser stops using them.

use super::sftp::{Attrs, Sftp, SftpReader, SftpWriter};
use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

pub type R<T> = Result<T, String>;

/// Key of this computer (same as the frontend's).
pub const LOCAL: &str = "@local";
/// A remote session nobody looked at for this long is closed (unless the
/// file panel shows that host).
const IDLE_CLOSE: Duration = Duration::from_secs(120);

#[derive(Debug, Clone)]
pub struct Meta {
    pub dir: bool,
    pub size: u64,
    pub mtime: u64,
    pub symlink: bool,
}

pub struct ExecOut {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
    /// Output hit `max_out` (the process was stopped).
    pub truncated: bool,
    pub timed_out: bool,
    pub cancelled: bool,
}

impl ExecOut {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
    /// The program is not installed (sh's "command not found").
    pub fn missing(&self) -> bool {
        self.code == Some(127)
    }
    pub fn stdout_str(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    pub fn error(&self) -> String {
        let last = self.stderr.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
        if !last.is_empty() {
            last.to_string()
        } else if self.timed_out {
            "timed out".into()
        } else {
            format!("exited with code {}", self.code.unwrap_or(-1))
        }
    }
}

/// Writes a file; `finish` reports errors the last writes may have hit.
pub trait FileWriter: Write + Send {
    fn finish(&mut self) -> io::Result<()>;
}

impl FileWriter for SftpWriter {
    fn finish(&mut self) -> io::Result<()> {
        SftpWriter::finish(self)
    }
}

impl FileWriter for std::fs::File {
    fn finish(&mut self) -> io::Result<()> {
        self.flush()
    }
}

pub fn no_window(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

/// Quote for a POSIX shell (also valid in fish).
pub fn sh_quote(s: &str) -> String {
    if !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_./=:@%+,".contains(&b)) {
        return s.to_string();
    }
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Run a command, collecting at most `max_out` bytes of stdout; stopped after
/// `timeout`, or when `cancel` returns true. Partial output is kept.
pub fn run(mut cmd: Command, timeout: Duration, max_out: usize, cancel: &dyn Fn() -> bool) -> io::Result<ExecOut> {
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    no_window(&mut cmd);
    let mut child = cmd.spawn()?;
    let full = Arc::new(AtomicBool::new(false));
    let out = {
        let mut pipe = child.stdout.take().unwrap();
        let full = full.clone();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut chunk = [0u8; 64 * 1024];
            loop {
                match pipe.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let room = max_out.saturating_sub(buf.len());
                        buf.extend_from_slice(&chunk[..n.min(room)]);
                        if n > room {
                            full.store(true, Ordering::SeqCst);
                            break;
                        }
                    }
                }
            }
            buf
        })
    };
    let err = {
        let mut pipe = child.stderr.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = (&mut pipe).take(64 * 1024).read_to_end(&mut buf);
            let _ = tx.send(String::from_utf8_lossy(&buf).into_owned());
        });
        rx
    };
    let start = Instant::now();
    let (mut timed_out, mut cancelled, mut killed) = (false, false, false);
    let status = loop {
        if let Some(st) = child.try_wait()? {
            break Some(st);
        }
        if !killed {
            timed_out = start.elapsed() > timeout;
            cancelled = cancel();
            if timed_out || cancelled || full.load(Ordering::SeqCst) {
                let _ = child.kill();
                killed = true;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    let stdout = out.join().unwrap_or_default();
    // An ssh that forked a ControlPersist master leaves it holding stderr open.
    let stderr = err.recv_timeout(Duration::from_millis(300)).unwrap_or_default();
    Ok(ExecOut {
        code: if killed { None } else { status.and_then(|s| s.code()) },
        stdout,
        stderr,
        truncated: full.load(Ordering::SeqCst),
        timed_out,
        cancelled,
    })
}

// ------------------------------------------------------------------ remote

struct Conn {
    child: Child,
    sftp: Arc<Sftp>,
}

impl Conn {
    fn close(mut self) {
        drop(self.sftp);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct Remote {
    pub host: String,
    /// Directory for sshy's ControlMaster sockets (None: no multiplexing).
    control_dir: Option<PathBuf>,
    opts: OnceLock<Vec<String>>,
    conn: Mutex<Option<Conn>>,
    last_used: Mutex<Instant>,
    inflight: AtomicUsize,
    /// The connection went through our own ControlMaster (to stop on exit).
    used_master: AtomicBool,
    home: Mutex<Option<String>>,
}

/// Marks a remote as in use while alive.
pub struct Busy(Arc<Remote>);

impl Drop for Busy {
    fn drop(&mut self) {
        *self.0.last_used.lock().unwrap() = Instant::now();
        self.0.inflight.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Whether the user's ssh config already sets up connection sharing.
fn ssh_g_control_path(stdout: &str) -> bool {
    stdout.lines().any(|l| {
        l.strip_prefix("controlpath ")
            .map(str::trim)
            .is_some_and(|v| !v.is_empty() && !v.eq_ignore_ascii_case("none"))
    })
}

fn with_hint(msg: String) -> String {
    let lower = msg.to_ascii_lowercase();
    if lower.contains("permission denied") || lower.contains("host key verification failed") || lower.contains("passphrase") {
        format!("{msg} — the file browser connects without prompts: use a key or ssh-agent, and connect once in a terminal to accept the host key")
    } else {
        msg
    }
}

impl Remote {
    pub fn new(host: &str, control_dir: Option<PathBuf>) -> Self {
        Remote {
            host: host.to_string(),
            control_dir,
            opts: OnceLock::new(),
            conn: Mutex::new(None),
            last_used: Mutex::new(Instant::now()),
            inflight: AtomicUsize::new(0),
            used_master: AtomicBool::new(false),
            home: Mutex::new(None),
        }
    }

    pub fn busy(self: &Arc<Self>) -> Busy {
        self.inflight.fetch_add(1, Ordering::SeqCst);
        *self.last_used.lock().unwrap() = Instant::now();
        Busy(self.clone())
    }

    fn opts(&self) -> &[String] {
        self.opts.get_or_init(|| {
            let mut o: Vec<String> = [
                "BatchMode=yes",
                "ConnectTimeout=10",
                "ServerAliveInterval=10",
                "ServerAliveCountMax=3",
                "ClearAllForwardings=yes",
                "RemoteCommand=none",
                "RequestTTY=no",
                "PermitLocalCommand=no",
            ]
            .iter()
            .flat_map(|v| ["-o".to_string(), v.to_string()])
            .collect();
            if let Some(dir) = &self.control_dir {
                let mut g = Command::new("ssh");
                g.args(["-G", &self.host]).stdin(Stdio::null()).stderr(Stdio::null());
                no_window(&mut g);
                let theirs = g
                    .output()
                    .map(|out| ssh_g_control_path(&String::from_utf8_lossy(&out.stdout)))
                    .unwrap_or(false);
                if !theirs {
                    let path = dir.join("%C").to_string_lossy().into_owned();
                    for v in ["ControlMaster=auto".to_string(), format!("ControlPath={path}"), "ControlPersist=60".into()] {
                        o.push("-o".into());
                        o.push(v);
                    }
                    self.used_master.store(true, Ordering::SeqCst);
                }
            }
            o
        })
    }

    fn connect(&self) -> R<Conn> {
        let mut cmd = Command::new("ssh");
        cmd.args(self.opts()).arg("-s").arg(&self.host).arg("sftp");
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        no_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| format!("failed to start ssh: {e}"))?;
        let stderr = Arc::new(Mutex::new(String::new()));
        {
            let mut pipe = child.stderr.take().unwrap();
            let stderr = stderr.clone();
            std::thread::spawn(move || {
                let mut buf = [0u8; 4096];
                while let Ok(n) = pipe.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    let mut s = stderr.lock().unwrap();
                    s.push_str(&String::from_utf8_lossy(&buf[..n]));
                    if s.len() > 8192 {
                        let cut = s.len() - 4096;
                        let cut = (cut..s.len()).find(|&i| s.is_char_boundary(i)).unwrap_or(s.len());
                        s.drain(..cut);
                    }
                }
            });
        }
        let out = child.stdout.take().unwrap();
        let inp = child.stdin.take().unwrap();
        match Sftp::start(out, inp) {
            Ok(sftp) => Ok(Conn { child, sftp: Arc::new(sftp) }),
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                std::thread::sleep(Duration::from_millis(50)); // let the stderr reader finish
                let err = stderr.lock().unwrap().clone();
                let last = err.lines().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim().to_string());
                Err(with_hint(last.unwrap_or_else(|| format!("cannot connect to {}: {e}", self.host))))
            }
        }
    }

    /// The host's SFTP session, connecting if needed (one at a time).
    pub fn sftp(&self) -> R<Arc<Sftp>> {
        let mut conn = self.conn.lock().unwrap();
        if let Some(c) = conn.as_ref() {
            if c.sftp.alive() {
                return Ok(c.sftp.clone());
            }
        }
        if let Some(old) = conn.take() {
            old.close();
        }
        let c = self.connect()?;
        let s = c.sftp.clone();
        *conn = Some(c);
        Ok(s)
    }

    /// Run `op`, reconnecting once if the session had died (idempotent ops only).
    pub fn with_sftp<T>(&self, op: impl Fn(&Arc<Sftp>) -> io::Result<T>) -> R<T> {
        let s = self.sftp()?;
        match op(&s) {
            Err(e) if !s.alive() => {
                let _ = e;
                let s = self.sftp()?;
                op(&s).map_err(|e| e.to_string())
            }
            r => r.map_err(|e| e.to_string()),
        }
    }

    pub fn connected(&self) -> bool {
        self.conn.lock().unwrap().as_ref().is_some_and(|c| c.sftp.alive())
    }

    pub fn close(&self) {
        if let Some(c) = self.conn.lock().unwrap().take() {
            c.close();
        }
    }

    /// Close if idle (nothing in flight, unused for IDLE_CLOSE).
    pub fn close_if_idle(&self) {
        if self.inflight.load(Ordering::SeqCst) == 0
            && self.last_used.lock().unwrap().elapsed() > IDLE_CLOSE
            && self.conn.lock().unwrap().is_some()
        {
            self.close();
        }
    }

    /// Ask our ControlMaster (if any) to exit.
    pub fn stop_master(&self) {
        if !self.used_master.load(Ordering::SeqCst) {
            return;
        }
        let mut cmd = Command::new("ssh");
        cmd.args(self.opts()).args(["-O", "exit", &self.host]);
        let _ = run(cmd, Duration::from_secs(2), 4096, &|| false);
    }

    pub fn home(&self) -> R<String> {
        if let Some(h) = self.home.lock().unwrap().clone() {
            return Ok(h);
        }
        let h = self.with_sftp(|s| s.realpath("."))?;
        *self.home.lock().unwrap() = Some(h.clone());
        Ok(h)
    }

    /// `ssh <host> "cd <dir> && exec <argv>"` (run by the remote login shell).
    pub fn command(&self, dir: Option<&str>, argv: &[String]) -> Command {
        let mut cmd = Command::new("ssh");
        cmd.args(self.opts()).arg(&self.host);
        let words: Vec<String> = argv.iter().map(|a| sh_quote(a)).collect();
        let script = match dir {
            Some(d) => format!("cd {} && exec {}", sh_quote(d), words.join(" ")),
            None => format!("exec {}", words.join(" ")),
        };
        cmd.arg(script);
        cmd
    }
}

// ------------------------------------------------------------------ Fs

#[derive(Clone)]
pub enum Fs {
    Local,
    Remote(Arc<Remote>),
}

fn meta_of(attrs: &Attrs) -> Meta {
    Meta {
        dir: attrs.is_dir(),
        size: attrs.size.unwrap_or(0),
        mtime: attrs.mtime.unwrap_or(0) as u64,
        symlink: attrs.is_link(),
    }
}

fn local_meta(p: &Path) -> io::Result<Meta> {
    let lm = std::fs::symlink_metadata(p)?;
    let symlink = lm.file_type().is_symlink();
    let m = if symlink { std::fs::metadata(p).unwrap_or(lm) } else { lm };
    let mtime = m.modified().ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    Ok(Meta { dir: m.is_dir(), size: if m.is_dir() { 0 } else { m.len() }, mtime, symlink })
}

fn es(e: io::Error) -> String {
    e.to_string()
}

impl Fs {
    pub fn is_local(&self) -> bool {
        matches!(self, Fs::Local)
    }

    pub fn home(&self) -> R<String> {
        match self {
            Fs::Local => dirs::home_dir().map(|p| p.to_string_lossy().into_owned()).ok_or("no home directory".into()),
            Fs::Remote(r) => r.home(),
        }
    }

    /// Expand a leading `~` (`~/x`, `~\x`) to the home directory.
    pub fn expand(&self, path: &str) -> R<String> {
        if path == "~" {
            return self.home();
        }
        if let Some(rest) = path.strip_prefix("~/").or_else(|| path.strip_prefix("~\\")) {
            return Ok(self.join(&self.home()?, rest));
        }
        Ok(path.to_string())
    }

    /// Lexically collapse `.`, `..` and repeated separators without resolving symlinks.
    pub fn normalize(&self, path: &str) -> String {
        match self {
            Fs::Remote(_) => posix_normalize(path),
            Fs::Local => {
                #[cfg(windows)]
                {
                    let mut out = PathBuf::new();
                    for comp in Path::new(path).components() {
                        match comp {
                            std::path::Component::CurDir => {}
                            std::path::Component::ParentDir => {
                                out.pop();
                            }
                            other => out.push(other.as_os_str()),
                        }
                    }
                    let s = out.to_string_lossy().into_owned();
                    if s.is_empty() { path.to_string() } else { s }
                }
                #[cfg(not(windows))]
                {
                    posix_normalize(path)
                }
            }
        }
    }

    pub fn join(&self, dir: &str, name: &str) -> String {
        match self {
            Fs::Local => Path::new(dir).join(name).to_string_lossy().into_owned(),
            Fs::Remote(_) => posix_join(dir, name),
        }
    }

    pub fn parent(&self, path: &str) -> Option<String> {
        match self {
            Fs::Local => Path::new(path).parent().map(|p| p.to_string_lossy().into_owned()),
            Fs::Remote(_) => posix_parent(path),
        }
    }

    pub fn file_name(&self, path: &str) -> String {
        match self {
            Fs::Local => Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.into()),
            Fs::Remote(_) => path.trim_end_matches('/').rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or("/").into(),
        }
    }

    /// Path from the root down: (label, path) for each ancestor and itself.
    pub fn crumbs(&self, path: &str) -> Vec<(String, String)> {
        let mut out = Vec::new();
        let mut cur = Some(path.to_string());
        while let Some(p) = cur {
            let parent = self.parent(&p).filter(|q| q != &p);
            let label = if parent.is_none() { p.clone() } else { self.file_name(&p) };
            out.push((label, p));
            cur = parent;
        }
        out.reverse();
        out
    }

    pub fn stat(&self, path: &str) -> R<Meta> {
        match self {
            Fs::Local => local_meta(Path::new(path)).map_err(es),
            Fs::Remote(r) => r.with_sftp(|s| s.stat(path)).map(|a| meta_of(&a)),
        }
    }

    /// Stat many paths in one round-trip (expands `~` and normalizes each path).
    pub fn stat_many(&self, paths: &[String]) -> R<Vec<Option<(String, Meta)>>> {
        let mut expanded = Vec::with_capacity(paths.len());
        for p in paths {
            expanded.push(self.normalize(&self.expand(p)?));
        }
        match self {
            Fs::Local => Ok(expanded
                .into_iter()
                .map(|p| local_meta(Path::new(&p)).ok().map(|m| (p, m)))
                .collect()),
            Fs::Remote(r) => {
                if expanded.is_empty() {
                    return Ok(Vec::new());
                }
                let attrs = r.with_sftp(|s| {
                    let res = s.stat_many(&expanded);
                    if !s.alive() {
                        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "sftp session closed"));
                    }
                    Ok(res)
                })?;
                Ok(expanded
                    .into_iter()
                    .zip(attrs)
                    .map(|(p, a)| a.ok().map(|a| (p, meta_of(&a))))
                    .collect())
            }
        }
    }

    pub fn exists(&self, path: &str) -> R<bool> {
        match self {
            Fs::Local => Ok(std::fs::symlink_metadata(path).is_ok()),
            Fs::Remote(r) => match r.with_sftp(|s| s.lstat(path)) {
                Ok(_) => Ok(true),
                Err(_) if r.connected() => Ok(false),
                Err(e) => Err(e),
            },
        }
    }

    /// Directory entries (symlinks followed for type and size), at most `max`.
    pub fn list(&self, dir: &str, max: usize) -> R<(Vec<(String, Meta)>, bool)> {
        match self {
            Fs::Local => {
                let mut out = Vec::new();
                for e in std::fs::read_dir(dir).map_err(es)? {
                    if out.len() >= max {
                        return Ok((out, true));
                    }
                    let Ok(e) = e else { continue };
                    let name = e.file_name().to_string_lossy().into_owned();
                    let meta = local_meta(&e.path()).unwrap_or(Meta { dir: false, size: 0, mtime: 0, symlink: true });
                    out.push((name, meta));
                }
                Ok((out, false))
            }
            Fs::Remote(r) => r.with_sftp(|s| {
                let (entries, truncated) = s.read_dir(dir, max)?;
                let links: Vec<String> =
                    entries.iter().filter(|(_, a)| a.is_link()).map(|(n, _)| posix_join(dir, n)).collect();
                let mut targets = s.stat_many(&links).into_iter();
                if !links.is_empty() && !s.alive() {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "sftp session closed"));
                }
                let list = entries
                    .into_iter()
                    .map(|(name, a)| {
                        if a.is_link() {
                            let t = targets.next().and_then(|t| t.ok());
                            let mut m = t.as_ref().map(meta_of).unwrap_or(Meta { dir: false, size: 0, mtime: 0, symlink: true });
                            m.symlink = true;
                            (name, m)
                        } else {
                            (name, meta_of(&a))
                        }
                    })
                    .collect();
                Ok((list, truncated))
            }),
        }
    }

    pub fn reader(&self, path: &str) -> R<Box<dyn Read + Send>> {
        match self {
            Fs::Local => Ok(Box::new(std::fs::File::open(path).map_err(es)?)),
            Fs::Remote(r) => {
                let s = r.sftp()?;
                Ok(Box::new(SftpReader::open(s, path).map_err(es)?))
            }
        }
    }

    /// Read at most `max` bytes from the start of a file.
    pub fn read_head(&self, path: &str, max: usize) -> R<Vec<u8>> {
        let go = |mut rd: Box<dyn Read + Send>| -> R<Vec<u8>> {
            let mut buf = Vec::new();
            rd.by_ref().take(max as u64).read_to_end(&mut buf).map_err(es)?;
            Ok(buf)
        };
        match self {
            Fs::Local => go(self.reader(path)?),
            Fs::Remote(r) => r.with_sftp(|s| {
                let mut buf = Vec::new();
                SftpReader::open_limited(s.clone(), path, max as u64)?.take(max as u64).read_to_end(&mut buf)?;
                Ok(buf)
            }),
        }
    }

    /// Read at most `max` bytes from the end of a file of known `size`.
    pub fn read_tail(&self, path: &str, size: u64, max: usize) -> R<Vec<u8>> {
        let start = size.saturating_sub(max as u64);
        match self {
            Fs::Local => {
                let mut f = std::fs::File::open(path).map_err(es)?;
                if start > 0 {
                    f.seek(SeekFrom::Start(start)).map_err(es)?;
                }
                let mut buf = Vec::new();
                f.take(max as u64).read_to_end(&mut buf).map_err(es)?;
                Ok(buf)
            }
            Fs::Remote(r) => r.with_sftp(|s| {
                let mut buf = Vec::new();
                let limit = start.saturating_add(max as u64);
                SftpReader::open_range(s.clone(), path, start, limit)?.take(max as u64).read_to_end(&mut buf)?;
                Ok(buf)
            }),
        }
    }

    pub fn writer(&self, path: &str) -> R<Box<dyn FileWriter>> {
        match self {
            Fs::Local => Ok(Box::new(std::fs::File::create(path).map_err(es)?)),
            Fs::Remote(r) => Ok(Box::new(SftpWriter::create(r.sftp()?, path).map_err(es)?)),
        }
    }

    /// Rename, replacing an existing `to`.
    pub fn rename(&self, from: &str, to: &str) -> R<()> {
        match self {
            Fs::Local => {
                #[cfg(windows)]
                if Path::new(to).is_file() {
                    std::fs::remove_file(to).map_err(es)?;
                }
                std::fs::rename(from, to).map_err(es)
            }
            Fs::Remote(r) => r.sftp()?.rename(from, to).map_err(es),
        }
    }

    pub fn remove_file(&self, path: &str) {
        match self {
            Fs::Local => {
                let _ = std::fs::remove_file(path);
            }
            Fs::Remote(r) => {
                if let Ok(s) = r.sftp() {
                    let _ = s.remove(path);
                }
            }
        }
    }

    pub fn mkdir(&self, path: &str) -> R<()> {
        match self {
            Fs::Local => std::fs::create_dir(path).map_err(es),
            Fs::Remote(r) => r.sftp()?.mkdir(path).map_err(es),
        }
    }

    /// Run `argv` in `dir`. A missing program gives exit code 127 on both sides.
    pub fn exec(&self, dir: &str, argv: &[String], timeout: Duration, max_out: usize, cancel: &dyn Fn() -> bool) -> R<ExecOut> {
        match self {
            Fs::Local => {
                let mut cmd = Command::new(&argv[0]);
                cmd.args(&argv[1..]).current_dir(dir);
                match run(cmd, timeout, max_out, cancel) {
                    Ok(o) => Ok(o),
                    Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(ExecOut {
                        code: Some(127),
                        stdout: Vec::new(),
                        stderr: format!("{}: command not found", argv[0]),
                        truncated: false,
                        timed_out: false,
                        cancelled: false,
                    }),
                    Err(e) => Err(e.to_string()),
                }
            }
            Fs::Remote(r) => {
                // Bring up the (shared) connection first, for one clear error.
                r.sftp()?;
                let out = run(r.command(Some(dir), argv), timeout, max_out, cancel).map_err(es)?;
                if out.code == Some(255) {
                    return Err(with_hint(out.error()));
                }
                Ok(out)
            }
        }
    }
}

pub fn posix_join(dir: &str, name: &str) -> String {
    if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

pub fn posix_normalize(path: &str) -> String {
    let abs = path.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                if !parts.is_empty() && *parts.last().unwrap() != ".." {
                    parts.pop();
                } else if !abs {
                    parts.push("..");
                }
            }
            s => parts.push(s),
        }
    }
    if abs {
        format!("/{}", parts.join("/"))
    } else if parts.is_empty() {
        ".".into()
    } else {
        parts.join("/")
    }
}

pub fn posix_parent(path: &str) -> Option<String> {
    let t = path.trim_end_matches('/');
    if t.is_empty() {
        return None;
    }
    match t.rfind('/') {
        Some(0) => Some("/".into()),
        Some(i) => Some(t[..i].into()),
        None => None,
    }
}

// --------------------------------------------------------------- registry

#[derive(Default)]
pub struct Hosts {
    remotes: Mutex<HashMap<String, Arc<Remote>>>,
    /// Host whose file panel is on screen; its session is kept open.
    visible: Mutex<Option<String>>,
    control_dir: OnceLock<Option<PathBuf>>,
}

/// Short, private directory for ControlMaster sockets (Unix socket paths are
/// limited to ~104 bytes, which rules out the app cache dir on macOS).
#[cfg(unix)]
fn make_control_dir() -> Option<PathBuf> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let uid = unsafe { libc::getuid() };
    let dir = PathBuf::from(format!("/tmp/sshy-{uid}"));
    let _ = std::fs::create_dir(&dir);
    let m = std::fs::symlink_metadata(&dir).ok()?;
    if !m.is_dir() || m.uid() != uid {
        return None;
    }
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    Some(dir)
}

/// Windows' OpenSSH has no connection multiplexing.
#[cfg(not(unix))]
fn make_control_dir() -> Option<PathBuf> {
    None
}

impl Hosts {
    pub fn fs(&self, host: &str) -> R<Fs> {
        if host == LOCAL {
            return Ok(Fs::Local);
        }
        if host.is_empty() || host.starts_with('-') {
            return Err(format!("invalid host: {host}"));
        }
        let dir = self.control_dir.get_or_init(make_control_dir).clone();
        let mut m = self.remotes.lock().unwrap();
        let r = m.entry(host.to_string()).or_insert_with(|| Arc::new(Remote::new(host, dir))).clone();
        Ok(Fs::Remote(r))
    }

    pub fn set_visible(&self, host: Option<String>) {
        *self.visible.lock().unwrap() = host;
    }

    /// Close sessions that the file panel no longer uses.
    pub fn reap(&self) {
        let visible = self.visible.lock().unwrap().clone();
        let all: Vec<_> = self.remotes.lock().unwrap().values().cloned().collect();
        for r in all {
            if visible.as_deref() != Some(r.host.as_str()) {
                r.close_if_idle();
            }
        }
    }

    /// After a wake-up the connections are most likely dead: drop them; the
    /// next request reconnects.
    pub fn on_resume(&self) {
        let all: Vec<_> = self.remotes.lock().unwrap().values().cloned().collect();
        for r in all {
            r.close();
        }
    }

    pub fn shutdown(&self) {
        let all: Vec<_> = self.remotes.lock().unwrap().values().cloned().collect();
        let threads: Vec<_> = all
            .into_iter()
            .map(|r| {
                std::thread::spawn(move || {
                    r.close();
                    r.stop_master();
                })
            })
            .collect();
        for t in threads {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn posix_paths() {
        assert_eq!(posix_join("/", "a"), "/a");
        assert_eq!(posix_join("/x", "a"), "/x/a");
        assert_eq!(posix_parent("/x/a"), Some("/x".into()));
        assert_eq!(posix_parent("/x"), Some("/".into()));
        assert_eq!(posix_parent("/"), None);
        let fs = Fs::Remote(Arc::new(Remote::new("h", None)));
        let c: Vec<_> = fs.crumbs("/home/me").into_iter().map(|(l, _)| l).collect();
        assert_eq!(c, ["/", "home", "me"]);
    }

    #[test]
    fn quoting() {
        assert_eq!(sh_quote("src/a.rs"), "src/a.rs");
        assert_eq!(sh_quote("it's"), "'it'\\''s'");
        assert_eq!(sh_quote(""), "''");
        assert_eq!(sh_quote("a b"), "'a b'");
        assert_eq!(sh_quote("!.git"), "'!.git'");
    }

    #[test]
    fn remote_command_line() {
        let r = Remote::new("h", None);
        let cmd = r.command(Some("/my dir"), &["git".into(), "status".into()]);
        let args: Vec<_> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert_eq!(args.last().unwrap(), "cd '/my dir' && exec git status");
        assert!(args.contains(&"BatchMode=yes".to_string()));
    }

    #[test]
    fn control_path_detection() {
        assert!(ssh_g_control_path("user me\ncontrolpath ~/.ssh/cm-%C\n"));
        assert!(!ssh_g_control_path("user me\ncontrolmaster false\n"));
        assert!(!ssh_g_control_path("controlpath none\n"));
    }

    #[test]
    fn posix_path_normalize() {
        assert_eq!(posix_normalize("/a/b/../c/./d"), "/a/c/d");
        assert_eq!(posix_normalize("/../../etc//hosts"), "/etc/hosts");
        assert_eq!(posix_normalize("/"), "/");
        assert_eq!(posix_normalize("/a/.."), "/");
        assert_eq!(posix_normalize("a/b/../c"), "a/c");
    }

    #[test]
    fn exec_limits() {
        #[cfg(unix)]
        {
            let out = Fs::Local
                .exec("/", &["sh".into(), "-c".into(), "yes | head -c 100000".into()], Duration::from_secs(5), 1000, &|| false)
                .unwrap();
            assert_eq!(out.stdout.len(), 1000);
            assert!(out.truncated);
            let out = Fs::Local
                .exec("/", &["sleep".into(), "5".into()], Duration::from_millis(100), 1000, &|| false)
                .unwrap();
            assert!(out.timed_out && !out.ok());
            let out = Fs::Local.exec("/", &["no-such-prog-xyz".into()], Duration::from_secs(1), 10, &|| false).unwrap();
            assert!(out.missing());
        }
    }
}

/// The remote path end to end, with a fake `ssh` on PATH that serves the
/// local OpenSSH `sftp-server` and runs commands with `sh`.
#[cfg(all(test, unix))]
mod remote_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn remote_via_fake_ssh() {
        let Some(server) = ["/usr/lib/openssh/sftp-server", "/usr/lib/sftp-server", "/usr/libexec/sftp-server"]
            .into_iter()
            .find(|p| Path::new(p).exists())
        else {
            return;
        };
        let base = std::env::temp_dir().join(format!("sshy-fake-ssh-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let bin = base.join("bin");
        let data = base.join("data dir");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(data.join("sub")).unwrap();
        std::fs::write(data.join("a.txt"), "hello\n").unwrap();
        std::fs::write(data.join("sub/b.txt"), "x").unwrap();
        let script = format!(
            "#!/bin/sh\nsub=0\nwhile [ $# -gt 0 ]; do case \"$1\" in -o) shift 2;; -s) sub=1; shift;; -O) exit 0;; -G) exit 0;; *) break;; esac; done\nshift\nif [ $sub = 1 ]; then cd {d} && exec {server}; fi\ncd {d} && exec sh -c \"$1\"\n",
            d = sh_quote(&data.to_string_lossy())
        );
        let ssh = bin.join("ssh");
        std::fs::write(&ssh, script).unwrap();
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap_or_default());
        std::env::set_var("PATH", path);

        let hosts = Hosts::default();
        let fs = hosts.fs("fake").unwrap();
        let home = fs.home().unwrap();
        assert_eq!(std::fs::canonicalize(&home).unwrap(), std::fs::canonicalize(&data).unwrap());
        let (mut list, _) = fs.list(&home, 100).unwrap();
        list.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(list.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["a.txt", "sub"]);
        assert!(list[1].1.dir && list[0].1.size == 6);
        assert_eq!(fs.read_head(&fs.join(&home, "a.txt"), 3).unwrap(), b"hel");
        assert_eq!(fs.read_tail(&fs.join(&home, "a.txt"), 6, 3).unwrap(), b"lo\n");
        assert_eq!(fs.expand("~/sub").unwrap(), fs.join(&home, "sub"));
        // Batch stat expands ~ and normalizes .. in one SFTP round-trip.
        let batch = fs
            .stat_many(&[
                "~/a.txt".into(),
                "~/sub/../sub/b.txt".into(),
                "~/sub".into(),
                "~/missing.txt".into(),
            ])
            .unwrap();
        assert_eq!(batch.len(), 4);
        assert!(batch[0].as_ref().is_some_and(|(p, m)| p == &fs.join(&home, "a.txt") && !m.dir));
        assert!(batch[1].as_ref().is_some_and(|(p, m)| p == &fs.join(&home, "sub/b.txt") && !m.dir));
        assert!(batch[2].as_ref().is_some_and(|(_, m)| m.dir));
        assert!(batch[3].is_none());
        // Commands run in the directory, with quoting surviving the remote shell.
        let out = fs
            .exec(&fs.join(&home, "sub"), &["sh".into(), "-c".into(), "pwd; echo \"$0\"".into(), "it's".into()], Duration::from_secs(5), 4096, &|| false)
            .unwrap();
        let s = out.stdout_str();
        assert!(s.contains("/sub\n") && s.ends_with("it's\n"), "{s:?}");
        assert!(fs.exec(&home, &["no-such-prog-xyz".into()], Duration::from_secs(5), 64, &|| false).unwrap().missing());
        // Write through SFTP, then idle close and reconnect.
        let mut w = fs.writer(&fs.join(&home, "up.bin")).unwrap();
        w.write_all(&vec![7u8; 100_000]).unwrap();
        w.finish().unwrap();
        drop(w);
        assert_eq!(std::fs::metadata(data.join("up.bin")).unwrap().len(), 100_000);
        let Fs::Remote(r) = &fs else { unreachable!() };
        assert!(r.connected());
        hosts.on_resume();
        assert!(!r.connected());
        assert!(fs.exists(&fs.join(&home, "a.txt")).unwrap());
        assert!(!fs.exists(&fs.join(&home, "nope")).unwrap());
        hosts.shutdown();
        let _ = std::fs::remove_dir_all(&base);
    }
}
