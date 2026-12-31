//! Persistent tunnels / background commands with supervision:
//! each enabled tunnel runs as a child process that is restarted with
//! backoff whenever it exits, and force-restarted after system wake.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TunnelKind {
    /// ssh -L [bind:]listen_port:target_host:target_port
    Local,
    /// ssh -R [bind:]listen_port:target_host:target_port
    Remote,
    /// ssh -D [bind:]listen_port (SOCKS proxy)
    Dynamic,
    /// Arbitrary command; `{host}` is substituted.
    Custom,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelDef {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub host: String,
    pub kind: TunnelKind,
    #[serde(default)]
    pub bind: Option<String>,
    /// Local port for -L/-D, remote port for -R. For custom commands it is an
    /// optional local port used to probe readiness.
    #[serde(default)]
    pub listen_port: Option<u16>,
    #[serde(default)]
    pub target_host: Option<String>,
    #[serde(default)]
    pub target_port: Option<u16>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub enabled: bool,
    /// Id of a tunnel this one depends on (e.g. a SOCKS proxy it goes
    /// through): it only starts once that tunnel is running, and restarts
    /// after that tunnel reconnects.
    #[serde(default)]
    pub after: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TunnelStatus {
    pub id: String,
    /// stopped | waiting | connecting | running | retrying | error
    pub state: &'static str,
    pub message: Option<String>,
    pub pid: Option<u32>,
    pub since: Option<u64>,
    pub retry_at: Option<u64>,
    pub restarts: u32,
    pub revision: u64,
}

impl TunnelStatus {
    fn next_revision() -> u64 {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn stopped(id: &str) -> Self {
        Self {
            id: id.to_string(),
            state: "stopped",
            message: None,
            pid: None,
            since: None,
            retry_at: None,
            restarts: 0,
            revision: Self::next_revision(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct TunnelsSnapshot {
    pub defs: Vec<TunnelDef>,
    pub statuses: Vec<TunnelStatus>,
}

struct Runtime {
    generation: u64,
    child: Option<ManagedChild>,
    failures: usize,
    status: TunnelStatus,
    logs: VecDeque<String>,
    log_bytes: usize,
    last_err: Option<String>,
}

struct State {
    defs: Vec<TunnelDef>,
    rt: HashMap<String, Runtime>,
    shutdown: bool,
    load_error: Option<String>,
}

#[derive(Clone)]
pub struct TunnelManager {
    state: Arc<Mutex<State>>,
    // Lock before State. Serializes mutations, including spawn through child
    // registration and removal through reap; never held during IPC or probes.
    lifecycle: Arc<Mutex<()>>,
    app: Option<AppHandle>,
    path: PathBuf,
}

#[cfg(windows)]
mod win_job {
    use std::ffi::c_void;
    use std::os::windows::io::AsRawHandle;
    use std::process::Child;

    type Handle = *mut c_void;

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectBasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct JobObjectExtendedLimitInformation {
        basic_limit_information: JobObjectBasicLimitInformation,
        io_info: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateJobObjectW(attrs: *const c_void, name: *const u16) -> Handle;
        fn SetInformationJobObject(
            job: Handle,
            class: u32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: Handle, process: Handle) -> i32;
        fn CloseHandle(handle: Handle) -> i32;
    }

    // std::process exposes the process handle but closes the primary thread
    // handle. Resume the suspended process only after job assignment succeeds.
    #[link(name = "ntdll")]
    extern "system" {
        fn NtResumeProcess(process: Handle) -> i32;
    }

    pub struct JobObject(Handle);
    unsafe impl Send for JobObject {}

    impl JobObject {
        pub fn new() -> std::io::Result<Self> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return Err(std::io::Error::last_os_error());
                }
                let mut info = JobObjectExtendedLimitInformation::default();
                info.basic_limit_information.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                let ok = SetInformationJobObject(
                    h,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    &info as *const _ as *const c_void,
                    std::mem::size_of::<JobObjectExtendedLimitInformation>() as u32,
                );
                if ok == 0 {
                    let err = std::io::Error::last_os_error();
                    CloseHandle(h);
                    return Err(err);
                }
                Ok(Self(h))
            }
        }

        pub fn assign_and_resume(&self, child: &Child) -> std::io::Result<()> {
            unsafe {
                let process = child.as_raw_handle();
                if AssignProcessToJobObject(self.0, process) == 0 {
                    return Err(std::io::Error::last_os_error());
                }
                let status = NtResumeProcess(process);
                if status < 0 {
                    return Err(std::io::Error::other(format!("NtResumeProcess: {status:#x}")));
                }
            }
            Ok(())
        }
    }

    impl Drop for JobObject {
        fn drop(&mut self) {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Call `f` with each non-empty line of a child's output until EOF. Bytes are
/// decoded lossily: stopping at invalid UTF-8 would close the pipe, and the
/// child's next write would kill it with SIGPIPE.
fn for_each_line(mut stream: impl Read, mut f: impl FnMut(String)) {
    let mut buf = [0; 8192];
    let mut line = Vec::new();
    loop {
        let n = match stream.read(&mut buf) {
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        // Drain overlong lines without retaining the discarded suffix.
        for &b in if n == 0 { b"\n" } else { &buf[..n] } {
            if matches!(b, b'\n' | b'\r') {
                let text = String::from_utf8_lossy(&line);
                let text = text.trim_end();
                if !text.is_empty() {
                    f(bounded(text, MAX_LINE_BYTES));
                }
                line.clear();
            } else if line.len() < MAX_LINE_BYTES {
                line.push(b);
            }
        }
        if n == 0 {
            return;
        }
    }
}

fn bounded(text: &str, limit: usize) -> String {
    text[..text.floor_char_boundary(limit)].to_string()
}

fn normalize_def(d: &mut TunnelDef) {
    d.host = d.host.trim().to_string();
    if d.kind == TunnelKind::Custom {
        d.bind = None;
    } else {
        d.command = None;
    }
    if matches!(d.kind, TunnelKind::Custom | TunnelKind::Dynamic) {
        d.target_host = None;
        d.target_port = None;
    }
}

/// Only a missing file or a successfully preserved backup permits a fresh start.
fn load_defs(path: &Path) -> io::Result<Vec<TunnelDef>> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    match serde_json::from_slice::<Vec<TunnelDef>>(&bytes) {
        Ok(mut defs) => {
            for d in &mut defs {
                normalize_def(d);
            }
            Ok(defs)
        }
        Err(e) => {
            let mut backup = path.with_extension("json.bad");
            if backup.try_exists()? {
                backup = path.with_extension(format!("json.{}.bad", new_id()));
            }
            std::fs::rename(path, &backup)?;
            eprintln!("sshy: {} is unreadable ({e}); moved to {}", path.display(), backup.display());
            Ok(Vec::new())
        }
    }
}

fn save_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("json.{}.tmp", new_id()));
    let mut file = std::fs::File::create_new(&tmp)?;
    let result = (|| {
        file.write_all(&serde_json::to_vec_pretty(value)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(tmp);
    }
    result
}

#[cfg(unix)]
#[derive(Debug, Clone, Serialize, Deserialize)]
struct PidEntry {
    pid: u32,
    cmd: String,
    #[serde(default)]
    started: Option<String>,
}

#[cfg(unix)]
fn process_start(pid: u32) -> Option<String> {
    #[cfg(target_os = "linux")]
    {
        // /proc field 22 (start ticks); comm may itself contain spaces or ')'.
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        Some(stat.rsplit_once(')')?.1.split_whitespace().nth(19)?.to_string())
    }
    #[cfg(not(target_os = "linux"))]
    {
        let out = Command::new("ps").args(["-o", "lstart=", "-p", &pid.to_string()]).output().ok()?;
        out.status.success().then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
    }
}

/// Kill processes from a previous run that are still alive and still running
/// exactly the command we started (guards against pid reuse).
#[cfg(unix)]
fn kill_orphans(entries: &HashMap<String, PidEntry>) {
    for e in entries.values() {
        if e.pid <= 1 || e.pid > i32::MAX as u32 || e.cmd.is_empty() {
            continue;
        }
        let out = Command::new("ps")
            .args(["-ww", "-o", "command=", "-p", &e.pid.to_string()])
            .output();
        let Ok(out) = out else { continue };
        let pid = e.pid as i32;
        if out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == e.cmd
            && (e.started.is_none() || process_start(e.pid) == e.started)
            && unsafe { libc::getpgid(pid) } == pid
        {
            unsafe { libc::kill(-pid, libc::SIGTERM) };
        }
    }
}

struct ManagedChild {
    child: Child,
    #[cfg(unix)]
    entry: PidEntry,
    #[cfg(windows)]
    job: win_job::JobObject,
}

impl ManagedChild {
    fn spawn(program: &str, args: &[String]) -> io::Result<Self> {
        let mut cmd = Command::new(program);
        cmd.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
            #[cfg(target_os = "linux")]
            unsafe {
                cmd.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                    Ok(())
                });
            }
            let child = cmd.spawn()?;
            let pid = child.id();
            let entry = PidEntry {
                pid,
                cmd: std::iter::once(program).chain(args.iter().map(String::as_str)).collect::<Vec<_>>().join(" "),
                started: process_start(pid),
            };
            Ok(Self { child, entry })
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            let job = win_job::JobObject::new()?;
            cmd.creation_flags(0x0800_0000 | 0x0000_0004); // CREATE_NO_WINDOW | CREATE_SUSPENDED
            let mut child = cmd.spawn()?;
            if let Err(e) = job.assign_and_resume(&child) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
            Ok(Self { child, job })
        }
    }

    fn exited(&mut self) -> io::Result<bool> {
        #[cfg(unix)]
        unsafe {
            // Don't reap yet: the leader pins the group ID through group cleanup.
            let mut info: libc::siginfo_t = std::mem::zeroed();
            let flags = libc::WEXITED | libc::WNOHANG | libc::WNOWAIT;
            if libc::waitid(libc::P_PID, self.child.id(), &mut info, flags) == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(info.si_pid() != 0)
        }
        #[cfg(windows)]
        {
            self.child.try_wait().map(|s| s.is_some())
        }
    }
}

/// Stop an entire batch (wake, dependency chain, shutdown) with a shared grace
/// period. Always signal the group before reaping, even on natural leader exit.
fn terminate(children: Vec<ManagedChild>) -> Option<io::Result<std::process::ExitStatus>> {
    #[cfg(unix)]
    let children = {
        let mut children = children;
        for c in &children {
            unsafe { libc::kill(-(c.child.id() as i32), libc::SIGTERM) };
        }
        // Give workers a chance to handle TERM even on natural leader exit.
        // Extend the grace period while a leader is still doing cleanup, but
        // don't stall every other tunnel for 600 ms per short-lived command.
        let deadline = Instant::now() + Duration::from_millis(600);
        if !children.is_empty() {
            std::thread::sleep(Duration::from_millis(50));
            while Instant::now() < deadline && children.iter_mut().any(|c| matches!(c.exited(), Ok(false))) {
                std::thread::sleep(Duration::from_millis(25));
            }
        }
        children
    };
    // The caller puts the failed leader first when its exit code is needed.
    let mut first = None;
    for mut c in children {
        #[cfg(unix)]
        unsafe { libc::kill(-(c.child.id() as i32), libc::SIGKILL) };
        #[cfg(windows)]
        drop(c.job); // KILL_ON_JOB_CLOSE includes descendants of an exited wrapper.
        let _ = c.child.kill();
        let status = c.child.wait();
        if first.is_none() {
            first = Some(status);
        }
    }
    first
}

/// Delays before the automatic retries (seconds); after the last one fails the
/// tunnel goes to `error` and waits for the user (or a wake-up).
const BACKOFF: [u64; 3] = [1, 5, 10];
const MAX_LOG_LINES: usize = 200;
const MAX_LINE_BYTES: usize = 4096;
const MAX_LOG_BYTES: usize = 256 * 1024;
const MAX_ERROR_BYTES: usize = 1024;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn new_id() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("t{:x}{:x}", now_ms(), n)
}

// ---------------------------------------------------------------------------
// Command construction
// ---------------------------------------------------------------------------

/// ssh flags that take a value.
const SSH_ARG_OPTS: &str = "BbcDEeFIiJLlmOoPpQRSWw";

fn is_ssh(program: &str) -> bool {
    let base = std::path::Path::new(program)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    base == "ssh" || base == "ssh.exe"
}

/// Make an ssh invocation suitable for supervision: drop `-f` (we must own
/// the process), ensure `-N` when there is no remote command, and add
/// keep-alive / fail-fast options unless the user set them explicitly.
///
/// Like OpenSSH, options may also follow the destination (`ssh host -fN -L …`):
/// they are read until the first other argument, which starts the remote
/// command. After `--` nothing more is an option.
fn normalize_ssh(args: Vec<String>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut user_opts: Vec<String> = Vec::new();
    let mut has_n = false;
    let mut dest_seen = false;
    let mut has_remote_cmd = false;
    let mut opts_done = false;
    let mut expect_value: Option<char> = None;

    for a in args {
        if let Some(flag) = expect_value.take() {
            if flag == 'o' {
                user_opts.push(a.split(['=', ' ']).next().unwrap_or("").to_ascii_lowercase());
            }
            out.push(a);
            continue;
        }
        if has_remote_cmd {
            out.push(a);
            continue;
        }
        if !opts_done && a == "--" {
            opts_done = true;
            out.push(a);
            continue;
        }
        if !opts_done && a.len() > 1 && a.starts_with('-') {
            let mut cluster = String::from("-");
            let chars: Vec<char> = a[1..].chars().collect();
            let mut i = 0;
            while i < chars.len() {
                let c = chars[i];
                if SSH_ARG_OPTS.contains(c) {
                    cluster.push(c);
                    let rest: String = chars[i + 1..].iter().collect();
                    if rest.is_empty() {
                        expect_value = Some(c);
                    } else {
                        if c == 'o' {
                            user_opts.push(
                                rest.split(['=', ' ']).next().unwrap_or("").to_ascii_lowercase(),
                            );
                        }
                        cluster.push_str(&rest);
                    }
                    break;
                }
                match c {
                    'f' => {}
                    'N' | 'W' => {
                        has_n = true;
                        cluster.push(c);
                    }
                    _ => cluster.push(c),
                }
                i += 1;
            }
            if cluster.len() > 1 {
                out.push(cluster);
            }
            continue;
        }
        // The first other argument is the destination, the next one starts the command.
        if dest_seen {
            has_remote_cmd = true;
        }
        dest_seen = true;
        out.push(a);
    }

    let mut inject: Vec<String> = Vec::new();
    for (k, v) in [
        ("ExitOnForwardFailure", "yes"),
        ("ServerAliveInterval", "10"),
        ("ServerAliveCountMax", "3"),
        ("ConnectTimeout", "10"),
        ("BatchMode", "yes"),
    ] {
        if !user_opts.iter().any(|o| o == &k.to_ascii_lowercase()) {
            inject.push("-o".into());
            inject.push(format!("{k}={v}"));
        }
    }
    if !has_n && !has_remote_cmd {
        inject.push("-N".into());
    }
    inject.extend(out);
    inject
}

fn forward_host(host: &str) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    }
}

fn spec(bind: &Option<String>, rest: String) -> String {
    match bind.as_deref().map(str::trim) {
        Some(b) if !b.is_empty() => format!("{}:{rest}", forward_host(b)),
        _ => rest,
    }
}

pub fn build_command(def: &TunnelDef) -> Result<(String, Vec<String>), String> {
    let need = |v: Option<u16>, what: &str| v.ok_or_else(|| format!("{what} is required"));
    if def.listen_port == Some(0) {
        return Err("listen port must be positive".into());
    }
    let target_host = forward_host(
        def.target_host.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or("localhost"),
    );
    let host = def.host.trim().to_string();
    if host.is_empty() && def.kind != TunnelKind::Custom {
        return Err("host is required".into());
    }

    let (program, args): (String, Vec<String>) = match def.kind {
        TunnelKind::Local | TunnelKind::Remote => {
            let lp = need(def.listen_port, "listen port")?;
            let tp = need(def.target_port, "target port")?;
            if tp == 0 {
                return Err("target port must be positive".into());
            }
            let flag = if def.kind == TunnelKind::Local { "-L" } else { "-R" };
            (
                "ssh".into(),
                vec![
                    flag.into(),
                    spec(&def.bind, format!("{lp}:{target_host}:{tp}")),
                    host,
                ],
            )
        }
        TunnelKind::Dynamic => {
            let lp = need(def.listen_port, "listen port")?;
            (
                "ssh".into(),
                vec!["-D".into(), spec(&def.bind, lp.to_string()), host],
            )
        }
        TunnelKind::Custom => {
            let raw = def.command.as_deref().unwrap_or("").trim();
            if raw.is_empty() {
                return Err("command is required".into());
            }
            if host.is_empty() && raw.contains("{host}") {
                return Err("{host} is used but no host is set".into());
            }
            let replaced = raw.replace("{host}", &host);
            let mut parts = shlex::split(&replaced).ok_or("could not parse command (unbalanced quotes?)")?;
            if parts.is_empty() {
                return Err("command is required".into());
            }
            let program = parts.remove(0);
            (program, parts)
        }
    };

    if is_ssh(&program) {
        Ok((program, normalize_ssh(args)))
    } else {
        Ok((program, args))
    }
}

/// POSIX-quote only when needed, so previews stay readable.
fn shell_quote(s: &str) -> String {
    let plain = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-+=/:.,@%{}".contains(c));
    if plain {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

pub fn preview(def: &TunnelDef) -> Result<String, String> {
    let (p, a) = build_command(def)?;
    Ok(std::iter::once(&p)
        .chain(a.iter())
        .map(|s| shell_quote(s))
        .collect::<Vec<_>>()
        .join(" "))
}

/// Whether the command talks to a server, so that it must be restarted after
/// a wake-up. Host-less local commands (a dev server, …) keep running.
fn uses_network(def: &TunnelDef) -> bool {
    !def.host.trim().is_empty() || build_command(def).is_ok_and(|(p, _)| is_ssh(&p))
}

/// Reject self-dependencies and cycles (A after B after A), which would wait forever.
fn check_dependency(defs: &[TunnelDef], def: &TunnelDef) -> Result<(), String> {
    let mut seen = vec![def.id.clone()];
    let mut next = def.after.clone().filter(|a| !a.is_empty());
    while let Some(id) = next {
        if seen.contains(&id) {
            return Err("circular \"start after\" dependency".into());
        }
        seen.push(id.clone());
        next = defs
            .iter()
            .find(|d| d.id == id && d.id != def.id)
            .and_then(|d| d.after.clone())
            .filter(|a| !a.is_empty());
    }
    Ok(())
}

/// None means there is intentionally no probe. DNS failures must never
/// fall back to declaring the process ready after three seconds.
fn probe_addrs(def: &TunnelDef) -> io::Result<Option<Vec<SocketAddr>>> {
    let Some(port) = def.listen_port else { return Ok(None) };
    if def.kind == TunnelKind::Remote {
        return Ok(None);
    }
    let bind = if def.kind == TunnelKind::Custom { "" } else { def.bind.as_deref().unwrap_or("") };
    let host = match bind.trim().trim_matches(['[', ']']) {
        "" | "*" | "localhost" => {
            return Ok(Some(vec![
                ([127, 0, 0, 1], port).into(),
                (std::net::Ipv6Addr::LOCALHOST, port).into(),
            ]));
        }
        "0.0.0.0" => "127.0.0.1",
        "::" => "::1",
        b => b,
    };
    Ok(Some((host, port).to_socket_addrs()?.collect()))
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

impl TunnelManager {
    pub fn new(app: AppHandle, path: PathBuf) -> Self {
        Self::load(Some(app), path)
    }

    fn load(app: Option<AppHandle>, path: PathBuf) -> Self {
        let (defs, load_error) = match load_defs(&path) {
            Ok(defs) => (defs, None),
            Err(e) => {
                let msg = format!("Cannot read {}: {e}", path.display());
                eprintln!("sshy: {msg}");
                (Vec::new(), Some(msg))
            }
        };
        let rt = defs.iter().map(|d| (d.id.clone(), Runtime::new(&d.id))).collect();
        #[cfg(unix)]
        {
            let pid_path = path.with_file_name("tunnel-pids.json");
            if let Some(old) = std::fs::read(&pid_path).ok().and_then(|s| serde_json::from_slice(&s).ok()) {
                kill_orphans(&old);
                let _ = std::fs::remove_file(pid_path);
            }
        }
        Self {
            state: Arc::new(Mutex::new(State { defs, rt, shutdown: false, load_error })),
            lifecycle: Arc::new(Mutex::new(())),
            app,
            path,
        }
    }

    // Derived from owned children, never a second independently mutable registry.
    fn save_pids(&self) {
        #[cfg(unix)]
        {
            let entries: HashMap<_, _> = self.state.lock().unwrap().rt.iter()
                .filter_map(|(id, r)| Some((id.clone(), r.child.as_ref()?.entry.clone())))
                .collect();
            let path = self.path.with_file_name("tunnel-pids.json");
            let result = if entries.is_empty() {
                std::fs::remove_file(path)
            } else {
                save_json(&path, &entries)
            };
            if let Err(e) = result {
                if e.kind() != io::ErrorKind::NotFound || !entries.is_empty() {
                    eprintln!("sshy: cannot update tunnel PID registry: {e}");
                }
            }
        }
    }

    fn emit(&self, status: &TunnelStatus) {
        let Some(app) = &self.app else { return };
        let _ = app.emit("tunnel-status", status);
        // Compute on the main thread, so late emissions can't install stale counts.
        let state = self.state.clone();
        let handle = app.clone();
        let _ = app.run_on_main_thread(move || {
            if let Some(tray) = handle.tray_by_id("main") {
                let (running, enabled) = {
                    let st = state.lock().unwrap();
                    let enabled = st.defs.iter().filter(|d| d.enabled).count();
                    let running = st
                        .defs
                        .iter()
                        .filter(|d| {
                            d.enabled
                                && st
                                    .rt
                                    .get(&d.id)
                                    .is_some_and(|r| r.status.state == "running")
                        })
                        .count();
                    (running, enabled)
                };
                let tip = if enabled == 0 {
                    "sshy".to_string()
                } else if running == enabled {
                    format!("sshy — {running} tunnel{} running", if running == 1 { "" } else { "s" })
                } else {
                    format!("sshy — {running}/{enabled} tunnels running")
                };
                let _ = tray.set_tooltip(Some(tip));
            }
        });
    }

    pub fn snapshot(&self) -> TunnelsSnapshot {
        let st = self.state.lock().unwrap();
        TunnelsSnapshot {
            defs: st.defs.clone(),
            statuses: st
                .defs
                .iter()
                .map(|d| {
                    st.rt
                        .get(&d.id)
                        .map(|r| r.status.clone())
                        .unwrap_or_else(|| TunnelStatus::stopped(&d.id))
                })
                .collect(),
        }
    }

    pub fn logs(&self, id: &str) -> Vec<String> {
        let st = self.state.lock().unwrap();
        st.rt
            .get(id)
            .map(|r| r.logs.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn upsert(&self, mut def: TunnelDef) -> Result<TunnelDef, String> {
        normalize_def(&mut def);
        build_command(&def)?; // validate
        if def.id.is_empty() {
            def.id = new_id();
        }
        if def.after.as_deref().is_some_and(str::is_empty) {
            def.after = None;
        }
        if def.name.trim().is_empty() {
            def.name = match def.kind {
                TunnelKind::Local => format!("L {}", def.listen_port.unwrap_or(0)),
                TunnelKind::Remote => format!("R {}", def.listen_port.unwrap_or(0)),
                TunnelKind::Dynamic => format!("SOCKS {}", def.listen_port.unwrap_or(0)),
                TunnelKind::Custom => def
                    .command
                    .as_deref()
                    .and_then(|c| shlex::split(c)?.into_iter().next())
                    .map(|p| p.rsplit(['/', '\\']).next().unwrap_or(&p).to_string())
                    .unwrap_or_else(|| "command".into()),
            };
        }
        self.mutate(&def.id, |defs| {
            check_dependency(defs, &def)?;
            if let Some(existing) = defs.iter_mut().find(|d| d.id == def.id) {
                *existing = def.clone();
            } else {
                defs.push(def.clone());
            }
            Ok(())
        })?;
        Ok(def)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        self.mutate(id, |defs| {
            defs.retain(|d| d.id != id);
            for d in defs {
                if d.after.as_deref() == Some(id) {
                    d.after = None;
                }
            }
            Ok(())
        })
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), String> {
        self.mutate(id, |defs| {
            let d = defs.iter_mut().find(|d| d.id == id).ok_or("unknown tunnel")?;
            d.enabled = enabled;
            Ok(())
        })
    }

    /// Validate and persist a private copy before touching live definitions or children.
    fn mutate(
        &self,
        id: &str,
        edit: impl FnOnce(&mut Vec<TunnelDef>) -> Result<(), String>,
    ) -> Result<(), String> {
        let guard = self.lifecycle.lock().unwrap();
        let mut defs = {
            let st = self.state.lock().unwrap();
            if st.shutdown {
                return Err("shutting down".into());
            }
            if let Some(e) = &st.load_error {
                return Err(e.clone());
            }
            st.defs.clone()
        };
        edit(&mut defs)?;
        save_json(&self.path, &defs).map_err(|e| format!("Cannot save {}: {e}", self.path.display()))?;
        self.replace(guard, HashSet::from([id.to_string()]), Some(defs), None);
        Ok(())
    }

    pub fn start_enabled(&self) {
        self.restart_matching(|_| true);
    }

    pub fn restart(&self, id: &str) {
        self.restart_matching(|d| d.id == id);
    }

    pub fn on_resume(&self) {
        self.restart_matching(uses_network);
    }

    fn restart_matching(&self, matches: impl Fn(&TunnelDef) -> bool) {
        let guard = self.lifecycle.lock().unwrap();
        let ids = {
            let st = self.state.lock().unwrap();
            if st.shutdown {
                return;
            }
            st.defs.iter().filter(|d| d.enabled && matches(d)).map(|d| d.id.clone()).collect()
        };
        self.replace(guard, ids, None, None);
    }

    pub fn shutdown(&self) {
        let _guard = self.lifecycle.lock().unwrap();
        let children = {
            let mut st = self.state.lock().unwrap();
            st.shutdown = true;
            st.rt.values_mut().filter_map(|r| {
                r.status = TunnelStatus::stopped(&r.status.id);
                r.generation = r.status.revision;
                r.child.take()
            }).collect()
        };
        terminate(children);
        self.save_pids();
    }

    /// All down transitions use the same barrier. Invalidate the entire old
    /// dependency chain atomically, reap it, then release the new supervisors.
    fn replace(
        &self,
        guard: std::sync::MutexGuard<'_, ()>,
        mut ids: HashSet<String>,
        defs: Option<Vec<TunnelDef>>,
        failure: Option<Failure>,
    ) {
        if ids.is_empty() {
            return;
        }
        let mut children = Vec::new();
        let mut statuses = Vec::new();
        {
            let mut st = self.state.lock().unwrap();
            // Include old edges before delete clears references. Don't revive
            // unrelated commands that have already exhausted their retry budget.
            loop {
                let before = ids.len();
                for d in &st.defs {
                    if d.enabled && d.after.as_ref().is_some_and(|a| ids.contains(a))
                        && st.rt[&d.id].status.state != "error"
                    {
                        ids.insert(d.id.clone());
                    }
                }
                if ids.len() == before {
                    break;
                }
            }
            if let Some(defs) = defs {
                st.defs = defs;
            }
            for id in ids {
                let enabled = st.defs.iter().find(|d| d.id == id).map(|d| d.enabled);
                let r = st.rt.entry(id.clone()).or_insert_with(|| Runtime::new(&id));
                let failed = failure.as_ref().is_some_and(|f| f.id == id);
                if let Some(child) = r.child.take() {
                    if failed {
                        children.insert(0, child);
                    } else {
                        children.push(child);
                    }
                }
                let restarts = r.status.restarts;
                r.status = TunnelStatus::stopped(&id);
                // Globally unique even across deletion and re-creation of an ID.
                r.generation = r.status.revision;
                if enabled == Some(true) {
                    r.status.state = "connecting";
                }
                if failed {
                    r.status.restarts = restarts;
                } else {
                    r.failures = 0;
                    statuses.push((r.status.clone(), None));
                }
                r.last_err = None;
                if enabled.is_none() {
                    st.rt.remove(&id);
                }
            }
        }
        let had_children = !children.is_empty();
        let exit = terminate(children);
        if had_children {
            self.save_pids();
        }
        if let Some(f) = failure {
            let mut retry = None;
            let mut st = self.state.lock().unwrap();
            let r = st.rt.get_mut(&f.id).unwrap();
            let reason = f.error.unwrap_or_else(|| {
                let what = match exit.unwrap() {
                    Ok(status) => match status.code() {
                        Some(c) => format!("exited with code {c}"),
                        None => "terminated by a signal".into(),
                    },
                    Err(e) => e.to_string(),
                };
                match f.stderr {
                    Some(line) => format!("{what}: {line}"),
                    None => what,
                }
            });
            if f.uptime > Duration::from_secs(30) {
                r.failures = 0;
            }
            r.status.pid = None;
            if !f.invalid && r.failures < BACKOFF.len() {
                let delay = BACKOFF[r.failures];
                r.failures += 1;
                r.log(format!("[sshy] {reason}; retrying in {delay}s"));
                r.status.state = "retrying";
                r.status.message = Some(reason);
                r.status.retry_at = Some(now_ms() + delay * 1000);
                r.status.restarts += 1;
                retry = Some(Duration::from_secs(delay));
            } else {
                let message = if f.invalid {
                    reason
                } else {
                    format!("gave up after {} retries: {reason}", BACKOFF.len())
                };
                r.log(format!("[sshy] {message}"));
                r.status.state = "error";
                r.status.message = Some(message);
            }
            r.status.revision = TunnelStatus::next_revision();
            r.generation = r.status.revision;
            statuses.push((r.status.clone(), retry));
        }
        drop(guard);
        for (status, delay) in statuses {
            self.emit(&status);
            if matches!(status.state, "connecting" | "retrying") {
                let this = self.clone();
                std::thread::spawn(move || this.supervise(status.id, status.revision, delay));
            }
        }
    }

    fn reader(&self, stream: impl Read + Send + 'static, id: &str, gen: u64, stderr: bool) {
        let state = self.state.clone();
        let id = id.to_string();
        std::thread::spawn(move || {
            for_each_line(stream, |line| {
                let mut st = state.lock().unwrap();
                if let Some(r) = st.rt.get_mut(&id).filter(|r| r.generation == gen) {
                    if stderr {
                        r.last_err = Some(bounded(&line, MAX_ERROR_BYTES));
                    }
                    r.log(line);
                }
            });
        });
    }

    fn supervise(&self, id: String, gen: u64, delay: Option<Duration>) {
        if let Some(delay) = delay {
            let deadline = Instant::now() + delay;
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(200));
                if !self.state.lock().unwrap().current(&id, gen) {
                    return;
                }
            }
        }
        let (def, guard) = loop {
            let guard = self.lifecycle.lock().unwrap();
            let mut st = self.state.lock().unwrap();
            if !st.current(&id, gen) {
                return;
            }
            let State { defs, rt, .. } = &mut *st;
            let Some(def) = defs.iter().find(|d| d.id == id && d.enabled) else { return };
            let dep = def.after.as_ref().and_then(|a| defs.iter().find(|d| &d.id == a));
            // A leader can exit between its own monitor ticks. Do not start
            // another process against a known-dead prerequisite in that gap.
            let Some(dep) = dep.filter(|d| !d.enabled || !rt.get_mut(&d.id).unwrap().ready()) else {
                break (def.clone(), guard);
            };
            let message = format!("waiting for {}", dep.name);
            let r = st.rt.get_mut(&id).unwrap();
            let status = if r.status.state != "waiting" {
                r.log(format!("[sshy] {message}"));
                r.status.state = "waiting";
                r.status.message = Some(message);
                r.status.retry_at = None;
                r.status.revision = TunnelStatus::next_revision();
                Some(r.status.clone())
            } else {
                None
            };
            drop(st);
            drop(guard);
            if let Some(status) = status {
                self.emit(&status);
            }
            std::thread::sleep(Duration::from_millis(300));
        };
        // Keep the lifecycle guard from the readiness check through spawn and
        // registration. Shutdown or a replacement can never miss a child.
        let started = Instant::now();
        let result = build_command(&def).map_err(|e| (e, true)).and_then(|(program, args)| {
            ManagedChild::spawn(&program, &args)
                .map_err(|e| (format!("failed to start `{program}`: {e}"), false))
        });
        let mut child = match result {
            Ok(child) => child,
            Err((error, invalid)) => {
                let failure = Failure {
                    id: id.clone(),
                    error: Some(bounded(&error, MAX_ERROR_BYTES)),
                    invalid,
                    uptime: Duration::ZERO,
                    stderr: None,
                };
                self.replace(guard, HashSet::from([id]), None, Some(failure));
                return;
            }
        };
        let stdout = child.child.stdout.take().unwrap();
        let stderr = child.child.stderr.take().unwrap();
        let status = {
            let mut st = self.state.lock().unwrap();
            let r = st.rt.get_mut(&id).unwrap();
            r.log(format!("$ {}", preview(&def).unwrap_or_default()));
            r.status.state = "connecting";
            r.status.message = None;
            r.status.pid = Some(child.child.id());
            r.status.since = Some(now_ms());
            r.status.retry_at = None;
            r.status.revision = TunnelStatus::next_revision();
            r.child = Some(child);
            r.status.clone()
        };
        self.reader(stdout, &id, gen, false);
        self.reader(stderr, &id, gen, true);
        self.save_pids();
        drop(guard);
        self.emit(&status);

        let mut probe = probe_addrs(&def);
        let mut up = false;
        loop {
            std::thread::sleep(Duration::from_millis(300));
            if !self.state.lock().unwrap().current(&id, gen) {
                return;
            }
            let ready = !up && match &probe {
                Ok(Some(addrs)) => addrs.iter().any(|addr| {
                    TcpStream::connect_timeout(addr, Duration::from_millis(300)).is_ok()
                }),
                Ok(None) => started.elapsed() > Duration::from_secs(3),
                Err(_) => {
                    probe = probe_addrs(&def);
                    false
                }
            };
            let guard = self.lifecycle.lock().unwrap();
            let mut st = self.state.lock().unwrap();
            if !st.current(&id, gen) {
                return;
            }
            let r = st.rt.get_mut(&id).unwrap();
            let exited = r.child.as_mut().unwrap().exited();
            match exited {
                Ok(false) if ready => {
                    up = true;
                    r.status.state = "running";
                    r.status.since = Some(now_ms());
                    r.status.revision = TunnelStatus::next_revision();
                    let status = r.status.clone();
                    drop(st);
                    drop(guard);
                    self.emit(&status);
                }
                Ok(false) => {}
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                _ => {
                    let failure = Failure {
                        id: id.clone(),
                        error: exited.err().map(|e| e.to_string()),
                        invalid: false,
                        uptime: started.elapsed(),
                        stderr: r.last_err.take(),
                    };
                    drop(st);
                    self.replace(guard, HashSet::from([id]), None, Some(failure));
                    return;
                }
            }
        }
    }
}

struct Failure {
    id: String,
    error: Option<String>,
    invalid: bool,
    uptime: Duration,
    stderr: Option<String>,
}

impl State {
    fn current(&self, id: &str, gen: u64) -> bool {
        !self.shutdown && self.rt.get(id).is_some_and(|r| r.generation == gen)
    }
}

impl Runtime {
    fn new(id: &str) -> Self {
        Self {
            generation: 0,
            child: None,
            failures: 0,
            status: TunnelStatus::stopped(id),
            logs: VecDeque::new(),
            log_bytes: 0,
            last_err: None,
        }
    }

    fn ready(&mut self) -> bool {
        self.status.state == "running"
            && self.child.as_mut().is_some_and(|c| matches!(c.exited(), Ok(false)))
    }

    fn log(&mut self, mut line: String) {
        if line.len() > MAX_LINE_BYTES {
            line = bounded(&line, MAX_LINE_BYTES);
        }
        self.log_bytes += line.len();
        self.logs.push_back(line);
        while self.logs.len() > MAX_LOG_LINES || self.log_bytes > MAX_LOG_BYTES {
            self.log_bytes -= self.logs.pop_front().unwrap().len();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    fn def(kind: TunnelKind) -> TunnelDef {
        TunnelDef {
            id: "x".into(),
            name: "x".into(),
            host: "gpu".into(),
            kind,
            bind: None,
            listen_port: Some(8888),
            target_host: None,
            target_port: Some(8889),
            command: None,
            enabled: false,
            after: None,
        }
    }

    #[test]
    fn bounds_lines_and_retained_log_bytes() {
        let mut input = vec![0xff; 2_000_000];
        input.extend_from_slice(b"\rprogress\r\nlast");
        let mut r = Runtime::new("x");
        for_each_line(&input[..], |l| r.log(l));
        assert!(r.logs[0].len() <= MAX_LINE_BYTES);
        assert_eq!(r.logs[1], "progress");
        assert_eq!(r.logs[2], "last");
        for _ in 0..300 {
            r.log("x".repeat(MAX_LINE_BYTES));
        }
        assert_eq!(r.log_bytes, MAX_LOG_BYTES);
        assert_eq!(r.logs.len(), MAX_LOG_BYTES / MAX_LINE_BYTES);
    }

    #[test]
    fn validates_ports_and_normalizes_bind_and_target() {
        let mut d = def(TunnelKind::Local);
        d.bind = Some("::1".into());
        d.target_host = Some("2001:db8::2".into());
        assert!(build_command(&d).unwrap().1.contains(&"[::1]:8888:[2001:db8::2]:8889".into()));
        d.bind = Some("[::]".into());
        assert_eq!(probe_addrs(&d).unwrap().unwrap(), vec!["[::1]:8888".parse::<SocketAddr>().unwrap()]);
        d.bind = Some("invalid address".into());
        assert!(probe_addrs(&d).is_err());
        d.target_port = Some(0);
        assert!(build_command(&d).is_err());
        d.kind = TunnelKind::Custom;
        d.host = "  gpu  ".into();
        d.command = Some("echo ok".into());
        normalize_def(&mut d);
        assert_eq!(d.host, "gpu");
        assert_eq!((d.bind.as_ref(), d.target_port), (None, None));
        assert_eq!(probe_addrs(&d).unwrap().unwrap().len(), 2);
        d.listen_port = None;
        assert!(probe_addrs(&d).unwrap().is_none());
        d.listen_port = Some(0);
        assert!(build_command(&d).is_err());
    }

    fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sshy-test-{}-{}", std::process::id(), new_id()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn failed_read_or_replace_never_commits() {
        let dir = temp_dir();
        let path = dir.join("tunnels.json");
        let t = TunnelManager::load(None, path.clone());
        let mut d = def(TunnelKind::Dynamic);
        d.host = " gpu ".into();
        t.upsert(d.clone()).unwrap();
        assert_eq!(load_defs(&path).unwrap()[0].host, "gpu");
        let before = t.snapshot().statuses[0].revision;
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap(); // force rename failure even as root
        assert!(t.set_enabled("x", true).is_err());
        assert!(t.delete("x").is_err());
        assert!(!t.snapshot().defs[0].enabled);
        assert_eq!(t.snapshot().statuses[0].revision, before);
        let unreadable = TunnelManager::load(None, path.clone());
        std::fs::remove_dir(&path).unwrap();
        assert!(unreadable.upsert(d).is_err());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(dir).unwrap();
    }

    #[cfg(unix)]
    fn eventually(mut ready: impl FnMut() -> bool) {
        let start = Instant::now();
        while !ready() {
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    #[test]
    fn natural_exit_and_stop_clean_up_term_ignoring_descendants() {
        use std::io::BufRead;
        for natural in [true, false] {
            let end = if natural { "exit 7" } else { "wait" };
            let script = format!("(trap '' TERM; echo ready; exec sleep 10) & {end}");
            let mut c = ManagedChild::spawn("sh", &["-c".into(), script]).unwrap();
            let mut reader = io::BufReader::new(c.child.stdout.take().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "ready");
            if natural {
                eventually(|| c.exited().unwrap());
            }
            let start = Instant::now();
            let status = terminate(vec![c]).unwrap().unwrap();
            if natural {
                assert_eq!(status.code(), Some(7));
            }
            // The worker inherited stdout, so EOF proves it no longer holds the pipe.
            assert_eq!(reader.read_line(&mut line).unwrap(), 0);
            assert!(start.elapsed() < Duration::from_secs(3));
        }
    }

    #[cfg(unix)]
    #[test]
    fn replacement_invalidates_dependency_chain_and_stale_supervisors() {
        let dir = temp_dir();
        let path = dir.join("tunnels.json");
        let registry = dir.join("tunnel-pids.json");
        let t = TunnelManager::load(None, path.clone());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut d = def(TunnelKind::Custom);
        d.command = Some("sleep 30".into());
        d.enabled = true;
        d.listen_port = Some(listener.local_addr().unwrap().port());
        for (id, after) in [("a", None), ("b", Some("a")), ("c", Some("b"))] {
            d.id = id.into();
            d.after = after.map(str::to_string);
            t.upsert(d.clone()).unwrap();
            d.host.clear(); // only A is a direct wake target
        }
        eventually(|| t.snapshot().statuses.iter().all(|s| s.state == "running"));
        let old = t.snapshot();
        let gen = t.state.lock().unwrap().rt["a"].generation;
        drop(listener);
        t.restart("a");
        let after = t.snapshot();
        for (new, prior) in after.statuses.iter().zip(&old.statuses) {
            assert_ne!(new.state, "running");
            assert!(new.revision > prior.revision);
        }
        eventually(|| t.snapshot().statuses[1..].iter().all(|s| s.state == "waiting" && s.pid.is_none()));
        t.on_resume();
        t.set_enabled("a", false).unwrap();
        t.on_resume();
        t.supervise("a".into(), gen, None);
        let stopped = t.snapshot();
        assert_eq!(stopped.statuses[0].state, "stopped");
        assert!(stopped.statuses[0].revision > after.statuses[0].revision);
        assert!(!registry.exists());
        t.delete("a").unwrap();
        assert!(load_defs(&path).unwrap()[0].after.is_none());
        eventually(|| registry.exists());
        t.shutdown();
        t.restart("b");
        t.on_resume();
        assert!(t.snapshot().statuses.iter().all(|s| s.state == "stopped"));
        assert!(!registry.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn concurrent_resume_disable_and_shutdown_cannot_revive_a_child() {
        let dir = temp_dir();
        let t = TunnelManager::load(None, dir.join("tunnels.json"));
        let mut d = def(TunnelKind::Custom);
        d.command = Some("sleep 30".into());
        d.enabled = true;
        d.listen_port = None;
        t.upsert(d).unwrap();
        eventually(|| t.snapshot().statuses[0].pid.is_some());
        let registry = dir.join("tunnel-pids.json");
        for quitting in [false, true] {
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|scope| {
                scope.spawn(|| {
                    barrier.wait();
                    t.on_resume();
                });
                barrier.wait();
                if quitting {
                    t.shutdown();
                } else {
                    t.set_enabled("x", false).unwrap();
                }
            });
            assert_eq!(t.snapshot().statuses[0].state, "stopped");
            assert!(!registry.exists());
            if !quitting {
                t.set_enabled("x", true).unwrap();
            }
        }
        assert!(t.set_enabled("x", true).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn failed_run_reaps_pid_and_disable_cancels_retry() {
        let dir = temp_dir();
        let t = TunnelManager::load(None, dir.join("tunnels.json"));
        let mut d = def(TunnelKind::Custom);
        d.command = Some("sh -c 'echo reason >&2; exit 7'".into());
        d.enabled = true;
        t.upsert(d).unwrap();
        eventually(|| t.snapshot().statuses[0].state == "retrying");
        let status = t.snapshot().statuses.remove(0);
        assert_eq!(status.message.as_deref(), Some("exited with code 7: reason"));
        assert_eq!(status.restarts, 1);
        assert!(!dir.join("tunnel-pids.json").exists());
        t.set_enabled("x", false).unwrap();
        t.supervise("x".into(), status.revision, None);
        assert_eq!(t.snapshot().statuses[0].state, "stopped");
        t.shutdown();
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn strips_f_and_keeps_values() {
        let out = normalize_ssh(s(&["-fND", "1080", "-o", "BatchMode=no", "gpu"]));
        assert!(!out.contains(&"-fND".to_string()));
        assert!(out.ends_with(&s(&["-ND", "1080", "-o", "BatchMode=no", "gpu"])));
        assert!(!out.contains(&"BatchMode=yes".to_string()));
        assert!(!out.contains(&"-N".to_string()));
    }

    #[test]
    fn reads_lines_past_invalid_utf8() {
        let mut lines = Vec::new();
        let input: &[u8] = b"ok\n\xff\xfebad \xe4\xbd\xa0\r\n\nlast";
        for_each_line(input, |l| lines.push(l));
        assert_eq!(lines, vec!["ok", "\u{fffd}\u{fffd}bad 你", "last"]);
    }

    #[test]
    fn unreadable_defs_are_moved_aside() {
        let dir = std::env::temp_dir().join(format!("sshy-defs-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("tunnels.json");
        std::fs::write(&path, "[{\"id\": \"a\", \"kind\": \"from-the-future\"}]").unwrap();
        assert!(load_defs(&path).unwrap().is_empty());
        assert!(!path.exists());
        assert!(dir.join("tunnels.json.bad").exists());
        assert!(load_defs(&path).unwrap().is_empty()); // missing file: nothing to load
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn options_after_the_destination() {
        // OpenSSH reads these as options too: -f must still go, -N is kept.
        let out = normalize_ssh(s(&["gpu", "-fN", "-L", "8080:localhost:80"]));
        assert!(out.ends_with(&s(&["gpu", "-N", "-L", "8080:localhost:80"])));
        assert_eq!(out.iter().filter(|a| *a == "-N").count(), 1);
        // Without -N there is still no remote command, so -N is added.
        let out = normalize_ssh(s(&["gpu", "-L", "1:a:2"]));
        assert!(out.contains(&"-N".to_string()));
        // Options set after the host count as the user's own.
        let out = normalize_ssh(s(&["gpu", "-o", "ConnectTimeout=3", "-R", "9:b:9"]));
        assert!(!out.contains(&"ConnectTimeout=10".to_string()));
        // The command starts at the first non-option; its flags are its own.
        let out = normalize_ssh(s(&["gpu", "-t", "tail", "-f", "log"]));
        assert!(out.ends_with(&s(&["gpu", "-t", "tail", "-f", "log"])));
        assert!(!out.contains(&"-N".to_string()));
        // After `--` nothing is an option.
        let out = normalize_ssh(s(&["gpu", "--", "-f"]));
        assert!(out.ends_with(&s(&["gpu", "--", "-f"])));
        assert!(!out.contains(&"-N".to_string()));
    }

    #[test]
    fn adds_n_without_remote_command() {
        let out = normalize_ssh(s(&["-L", "1:a:2", "gpu"]));
        assert!(out.contains(&"-N".to_string()));
        let out = normalize_ssh(s(&["gpu", "tail", "-f", "log"]));
        assert!(!out.contains(&"-N".to_string()));
        assert!(out.ends_with(&s(&["gpu", "tail", "-f", "log"])));
    }

    #[test]
    fn rejects_dependency_cycles() {
        let mut a = def(TunnelKind::Dynamic);
        a.id = "a".into();
        let mut b = def(TunnelKind::Local);
        b.id = "b".into();
        b.after = Some("a".into());
        let defs = vec![a.clone(), b.clone()];
        assert!(check_dependency(&defs, &b).is_ok());
        a.after = Some("b".into()); // a -> b -> a
        assert!(check_dependency(&defs, &a).is_err());
        let mut c = def(TunnelKind::Local);
        c.id = "c".into();
        c.after = Some("c".into());
        assert!(check_dependency(&defs, &c).is_err());
        c.after = Some("missing".into()); // dangling: ignored, not an error
        assert!(check_dependency(&defs, &c).is_ok());
    }

    #[test]
    fn builds_kinds() {
        let (p, a) = build_command(&def(TunnelKind::Local)).unwrap();
        assert_eq!(p, "ssh");
        assert!(a.ends_with(&s(&["-L", "8888:localhost:8889", "gpu"])));
        let (_, a) = build_command(&def(TunnelKind::Dynamic)).unwrap();
        assert!(a.ends_with(&s(&["-D", "8888", "gpu"])));
        let mut c = def(TunnelKind::Custom);
        c.command = Some("ssh -f -N -D 1080 {host}".into());
        let (_, a) = build_command(&c).unwrap();
        assert!(a.ends_with(&s(&["-N", "-D", "1080", "gpu"])));
        assert!(!a.contains(&"-f".to_string()));
    }

    #[test]
    fn local_commands_need_no_host() {
        let mut c = def(TunnelKind::Custom);
        c.host = "".into();
        c.command = Some("python3 -m http.server 8000".into());
        let (p, a) = build_command(&c).unwrap();
        assert_eq!(p, "python3");
        assert_eq!(a, s(&["-m", "http.server", "8000"]));
        assert!(!uses_network(&c));
        c.command = Some("ssh -N -D 1080 {host}".into());
        assert!(build_command(&c).is_err()); // {host} without a host
        c.command = Some("ssh -N -D 1080 bastion".into());
        assert!(uses_network(&c));
        assert!(uses_network(&def(TunnelKind::Local)));
    }

    #[cfg(windows)]
    #[test]
    fn windows_job_resumes_the_assigned_process() {
        let mut c = ManagedChild::spawn("cmd.exe", &s(&["/d", "/c", "exit 7"])).unwrap();
        let start = Instant::now();
        while !c.exited().unwrap() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(terminate(vec![c]).unwrap().unwrap().code(), Some(7));
    }
}
