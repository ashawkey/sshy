//! Persistent tunnels / background commands with supervision:
//! each enabled tunnel runs as a child process that is restarted with
//! backoff whenever it exits, and force-restarted after system wake.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader};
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
}

impl TunnelStatus {
    fn stopped(id: &str) -> Self {
        Self {
            id: id.to_string(),
            state: "stopped",
            message: None,
            pid: None,
            since: None,
            retry_at: None,
            restarts: 0,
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
    child: Option<Child>,
    kick: bool,
    status: TunnelStatus,
    logs: VecDeque<String>,
    /// Incremented per spawned process; stderr readers tag lines with it.
    run: u64,
    /// Last stderr line of the current run (the most useful failure reason).
    last_err: Option<String>,
}

struct State {
    defs: Vec<TunnelDef>,
    rt: HashMap<String, Runtime>,
}

#[derive(Clone)]
pub struct TunnelManager {
    state: Arc<Mutex<State>>,
    app: AppHandle,
    path: PathBuf,
    /// pid + command line of every spawned child, so that orphans left by a
    /// crash / force-quit can be cleaned up on the next launch.
    pids: Arc<Mutex<HashMap<String, PidEntry>>>,
    /// Windows: a Job Object with KILL_ON_JOB_CLOSE so tunnel processes never
    /// outlive sshy even after a crash or force-quit.
    #[cfg(windows)]
    job: Arc<Option<win_job::JobObject>>,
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

    pub struct JobObject(Handle);
    unsafe impl Send for JobObject {}
    unsafe impl Sync for JobObject {}

    impl JobObject {
        pub fn new() -> Option<Self> {
            unsafe {
                let h = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if h.is_null() {
                    return None;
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
                    CloseHandle(h);
                    return None;
                }
                Some(Self(h))
            }
        }

        pub fn assign(&self, child: &Child) {
            unsafe {
                AssignProcessToJobObject(self.0, child.as_raw_handle());
            }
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
fn for_each_line(stream: impl std::io::Read, mut f: impl FnMut(String)) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        match reader.read_until(b'\n', &mut buf) {
            Ok(0) | Err(_) => return,
            Ok(_) => {
                let line = String::from_utf8_lossy(&buf);
                let line = line.trim_end();
                if !line.is_empty() {
                    f(line.to_string());
                }
            }
        }
    }
}

/// Read the saved definitions. A file that doesn't parse (truncated, or from a
/// newer version) is moved to `tunnels.json.bad` rather than being replaced
/// by the next save, so its definitions can still be recovered.
fn load_defs(path: &Path) -> Vec<TunnelDef> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Vec::new();
    };
    match serde_json::from_str(&text) {
        Ok(defs) => defs,
        Err(e) => {
            eprintln!("sshy: {} is unreadable ({e}); moved to .bad", path.display());
            let _ = std::fs::rename(path, path.with_extension("json.bad"));
            Vec::new()
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PidEntry {
    pid: u32,
    cmd: String,
}

/// Kill processes from a previous run that are still alive and still running
/// exactly the command we started (guards against pid reuse).
#[cfg(unix)]
fn kill_orphans(entries: &HashMap<String, PidEntry>) {
    for e in entries.values() {
        let out = Command::new("ps")
            .args(["-o", "command=", "-p", &e.pid.to_string()])
            .output();
        let Ok(out) = out else { continue };
        if String::from_utf8_lossy(&out.stdout).trim() == e.cmd {
            unsafe {
                // Children lead their own process group (see `supervise`).
                libc::kill(-(e.pid as i32), libc::SIGTERM);
                libc::kill(e.pid as i32, libc::SIGTERM);
            }
        }
    }
}

#[cfg(not(unix))]
fn kill_orphans(_entries: &HashMap<String, PidEntry>) {}

/// Stop a child and whatever it started (e.g. `npm run dev` → node): on Unix
/// each child leads its own process group, which gets SIGTERM first with a
/// brief grace period before SIGKILL. Must be called without holding `State`.
fn kill_child(c: &mut Child) {
    #[cfg(unix)]
    {
        let pgid = -(c.id() as i32);
        unsafe {
            libc::kill(pgid, libc::SIGTERM);
        }
        let deadline = Instant::now() + Duration::from_millis(600);
        while Instant::now() < deadline {
            match c.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                Err(_) => break,
            }
        }
        unsafe {
            libc::kill(pgid, libc::SIGKILL);
        }
    }
    let _ = c.kill();
    let _ = c.wait();
}

/// Delays before the automatic retries (seconds); after the last one fails the
/// tunnel goes to `error` and waits for the user (or a wake-up).
const BACKOFF: [u64; 3] = [1, 5, 10];
const MAX_LOG_LINES: usize = 200;
/// Exit reason when a tunnel is restarted on purpose (system wake-up, or the
/// tunnel it depends on went down); restarts immediately.
const RESTARTED: &str = "restarted (system wake-up or its dependency reconnected)";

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

fn spec(bind: &Option<String>, rest: String) -> String {
    match bind.as_deref().map(str::trim) {
        Some(b) if !b.is_empty() => format!("{b}:{rest}"),
        _ => rest,
    }
}

pub fn build_command(def: &TunnelDef) -> Result<(String, Vec<String>), String> {
    let need = |v: Option<u16>, what: &str| v.ok_or_else(|| format!("{what} is required"));
    let target_host = def
        .target_host
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("localhost")
        .to_string();
    let host = def.host.trim().to_string();
    if host.is_empty() && def.kind != TunnelKind::Custom {
        return Err("host is required".into());
    }

    let (program, args): (String, Vec<String>) = match def.kind {
        TunnelKind::Local | TunnelKind::Remote => {
            let lp = need(def.listen_port, "listen port")?;
            let tp = need(def.target_port, "target port")?;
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

/// Local address to probe to decide that a tunnel is up.
fn probe_addr(def: &TunnelDef) -> Option<SocketAddr> {
    let port = def.listen_port?;
    if def.kind == TunnelKind::Remote {
        return None;
    }
    let host = match def.bind.as_deref().map(str::trim) {
        Some("") | None | Some("*") | Some("0.0.0.0") | Some("localhost") => "127.0.0.1",
        Some("::") => "::1",
        Some(b) => b,
    };
    let host = host.trim_matches(['[', ']']);
    (host, port).to_socket_addrs().ok()?.next()
}

// ---------------------------------------------------------------------------
// Manager
// ---------------------------------------------------------------------------

impl TunnelManager {
    pub fn new(app: AppHandle, path: PathBuf) -> Self {
        let defs = load_defs(&path);
        let mut rt = HashMap::new();
        for d in &defs {
            rt.insert(d.id.clone(), Runtime::new(&d.id));
        }
        let pid_path = path.with_file_name("tunnel-pids.json");
        if let Some(old) = std::fs::read_to_string(&pid_path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, PidEntry>>(&s).ok())
        {
            kill_orphans(&old);
            let _ = std::fs::remove_file(&pid_path);
        }
        Self {
            state: Arc::new(Mutex::new(State { defs, rt })),
            app,
            path,
            pids: Arc::new(Mutex::new(HashMap::new())),
            #[cfg(windows)]
            job: Arc::new(win_job::JobObject::new()),
        }
    }

    fn record_pid(&self, id: &str, pid: u32, cmd: String) {
        let mut pids = self.pids.lock().unwrap();
        pids.insert(id.to_string(), PidEntry { pid, cmd });
        if let Ok(json) = serde_json::to_string(&*pids) {
            let _ = std::fs::write(self.path.with_file_name("tunnel-pids.json"), json);
        }
    }

    /// Start every tunnel that was enabled when the app last ran.
    pub fn start_enabled(&self) {
        let ids: Vec<String> = {
            let st = self.state.lock().unwrap();
            st.defs.iter().filter(|d| d.enabled).map(|d| d.id.clone()).collect()
        };
        for id in ids {
            self.start(&id);
        }
    }

    fn save(&self, st: &State) {
        static TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(json) = serde_json::to_string_pretty(&st.defs) {
            let seq = TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let tmp = self.path.with_extension(format!("json.{}.{seq}.tmp", std::process::id()));
            if std::fs::write(&tmp, json).is_ok() {
                if std::fs::rename(&tmp, &self.path).is_err() {
                    let _ = std::fs::remove_file(&tmp);
                }
            }
        }
    }

    fn emit(&self, status: &TunnelStatus) {
        let _ = self.app.emit("tunnel-status", status);
        if let Some(tray) = self.app.tray_by_id("main") {
            let (running, enabled) = {
                let st = self.state.lock().unwrap();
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
        build_command(&def)?; // validate
        if def.id.is_empty() {
            def.id = new_id();
        }
        if def.after.as_deref().is_some_and(str::is_empty) {
            def.after = None;
        }
        {
            let st = self.state.lock().unwrap();
            check_dependency(&st.defs, &def)?;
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
        let restart;
        {
            let mut st = self.state.lock().unwrap();
            if let Some(existing) = st.defs.iter_mut().find(|d| d.id == def.id) {
                *existing = def.clone();
            } else {
                st.defs.push(def.clone());
            }
            st.rt
                .entry(def.id.clone())
                .or_insert_with(|| Runtime::new(&def.id));
            restart = def.enabled;
            self.save(&st);
        }
        if restart {
            self.start(&def.id);
        } else {
            self.stop_runtime(&def.id);
        }
        Ok(def)
    }

    pub fn delete(&self, id: &str) {
        self.stop_runtime(id);
        let mut st = self.state.lock().unwrap();
        st.defs.retain(|d| d.id != id);
        for d in st.defs.iter_mut() {
            if d.after.as_deref() == Some(id) {
                d.after = None;
            }
        }
        st.rt.remove(id);
        self.save(&st);
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) {
        {
            let mut st = self.state.lock().unwrap();
            if let Some(d) = st.defs.iter_mut().find(|d| d.id == id) {
                d.enabled = enabled;
            }
            self.save(&st);
        }
        if enabled {
            self.start(id);
        } else {
            self.stop_runtime(id);
        }
    }

    /// Force-restart a running tunnel (or start it if it isn't running).
    pub fn restart(&self, id: &str) {
        let enabled = {
            let st = self.state.lock().unwrap();
            st.defs.iter().any(|d| d.id == id && d.enabled)
        };
        if enabled {
            self.start(id);
        }
    }

    /// Called after the system wakes up: existing TCP connections are most
    /// likely dead, so kill and restart every active tunnel immediately, and
    /// give the ones that had given up another round.
    pub fn on_resume(&self) {
        let failed: Vec<String> = {
            let mut guard = self.state.lock().unwrap();
            let st = &mut *guard;
            let mut failed = Vec::new();
            for d in st.defs.iter().filter(|d| uses_network(d)) {
                if let Some(r) = st.rt.get_mut(&d.id) {
                    match r.status.state {
                        "stopped" => {}
                        "error" => {
                            if d.enabled {
                                failed.push(d.id.clone());
                            }
                        }
                        _ => r.kick = true,
                    }
                }
            }
            failed
        };
        for id in failed {
            self.start(&id);
        }
    }

    pub fn shutdown(&self) {
        let mut children: Vec<Child> = {
            let mut st = self.state.lock().unwrap();
            st.rt
                .values_mut()
                .filter_map(|r| {
                    r.generation += 1;
                    r.child.take()
                })
                .collect()
        };
        for c in &mut children {
            kill_child(c);
        }
        let _ = std::fs::remove_file(self.path.with_file_name("tunnel-pids.json"));
    }

    fn stop_runtime(&self, id: &str) {
        let (child, status) = {
            let mut st = self.state.lock().unwrap();
            let Some(r) = st.rt.get_mut(id) else { return };
            r.generation += 1;
            let child = r.child.take();
            r.status = TunnelStatus::stopped(id);
            (child, r.status.clone())
        };
        if let Some(mut c) = child {
            kill_child(&mut c);
        }
        self.emit(&status);
        self.kick_dependents(id);
    }

    /// `id` went down: restart the tunnels that go through it, so they wait
    /// for it to come back instead of hanging on a dead path.
    fn kick_dependents(&self, id: &str) {
        let mut st = self.state.lock().unwrap();
        let deps: Vec<String> = st
            .defs
            .iter()
            .filter(|d| d.enabled && d.after.as_deref() == Some(id))
            .map(|d| d.id.clone())
            .collect();
        for dep in deps {
            if let Some(r) = st.rt.get_mut(&dep) {
                if r.status.state != "waiting" {
                    r.kick = true;
                }
            }
        }
    }

    /// The tunnel `def` must wait for: Some((name, is_running)), or None when
    /// it has no (existing) dependency.
    fn dependency(&self, def: &TunnelDef) -> Option<(String, bool)> {
        let after = def.after.as_deref()?;
        let st = self.state.lock().unwrap();
        let dep = st.defs.iter().find(|d| d.id == after)?;
        let running = st.rt.get(after).is_some_and(|r| r.status.state == "running");
        Some((dep.name.clone(), running))
    }

    fn start(&self, id: &str) {
        let (child, generation) = {
            let mut st = self.state.lock().unwrap();
            let Some(r) = st.rt.get_mut(id) else { return };
            r.generation += 1;
            let child = r.child.take();
            r.kick = false;
            r.status.restarts = 0;
            (child, r.generation)
        };
        if let Some(mut c) = child {
            kill_child(&mut c);
        }
        let this = self.clone();
        let id = id.to_string();
        std::thread::spawn(move || this.supervise(id, generation));
    }

    /// Update the status if this supervisor is still current. Returns false if
    /// the supervisor has been superseded and must exit.
    fn set_status(&self, id: &str, gen: u64, f: impl FnOnce(&mut TunnelStatus)) -> bool {
        let status = {
            let mut st = self.state.lock().unwrap();
            let Some(r) = st.rt.get_mut(id) else { return false };
            if r.generation != gen {
                return false;
            }
            f(&mut r.status);
            r.status.clone()
        };
        self.emit(&status);
        true
    }

    fn log_stderr(&self, id: &str, run: u64, line: String) {
        let mut st = self.state.lock().unwrap();
        if let Some(r) = st.rt.get_mut(id) {
            if r.run == run {
                r.last_err = Some(line.clone());
            }
            if r.logs.len() >= MAX_LOG_LINES {
                r.logs.pop_front();
            }
            r.logs.push_back(line);
        }
    }

    fn log(&self, id: &str, line: String) {
        let mut st = self.state.lock().unwrap();
        if let Some(r) = st.rt.get_mut(id) {
            if r.logs.len() >= MAX_LOG_LINES {
                r.logs.pop_front();
            }
            r.logs.push_back(line);
        }
    }

    fn supervise(&self, id: String, gen: u64) {
        let mut backoff_idx = 0usize;
        loop {
            let def = {
                let st = self.state.lock().unwrap();
                match (st.defs.iter().find(|d| d.id == id), st.rt.get(&id)) {
                    (Some(d), Some(r)) if r.generation == gen => d.clone(),
                    _ => return,
                }
            };
            // Ordered start: wait until the tunnel this one depends on is up.
            if let Some((name, false)) = self.dependency(&def) {
                let waiting = {
                    let st = self.state.lock().unwrap();
                    st.rt.get(&id).is_some_and(|r| r.status.state == "waiting")
                };
                if !waiting {
                    self.log(&id, format!("[sshy] waiting for {name}"));
                    if !self.set_status(&id, gen, |s| {
                        s.state = "waiting";
                        s.message = Some(format!("waiting for {name}"));
                        s.pid = None;
                        s.retry_at = None;
                    }) {
                        return;
                    }
                }
                std::thread::sleep(Duration::from_millis(300));
                {
                    let mut st = self.state.lock().unwrap();
                    let Some(r) = st.rt.get_mut(&id) else { return };
                    if r.generation != gen {
                        return;
                    }
                    r.kick = false; // a kick while waiting changes nothing
                }
                backoff_idx = 0;
                continue;
            }

            let (program, args) = match build_command(&def) {
                Ok(v) => v,
                Err(e) => {
                    self.set_status(&id, gen, |s| {
                        s.state = "error";
                        s.message = Some(e);
                        s.pid = None;
                    });
                    return;
                }
            };

            let mut cmd = Command::new(&program);
            cmd.args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                cmd.process_group(0); // so kill_child reaches its children too
            }
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            // Linux: have the kernel SIGTERM the child if sshy dies abruptly.
            #[cfg(target_os = "linux")]
            unsafe {
                use std::os::unix::process::CommandExt;
                cmd.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                    Ok(())
                });
            }

            let started = Instant::now();
            let spawn_result = cmd.spawn();
            let exit_message: String = match spawn_result {
                Err(e) => format!("failed to start `{program}`: {e}"),
                Ok(mut child) => {
                    #[cfg(windows)]
                    if let Some(job) = self.job.as_ref() {
                        job.assign(&child);
                    }
                    let pid = child.id();
                    self.record_pid(
                        &id,
                        pid,
                        std::iter::once(&program).chain(args.iter()).cloned().collect::<Vec<_>>().join(" "),
                    );
                    let run = {
                        let mut st = self.state.lock().unwrap();
                        match st.rt.get_mut(&id) {
                            Some(r) => {
                                r.run += 1;
                                r.last_err = None;
                                r.run
                            }
                            None => 0,
                        }
                    };
                    if let Some(stderr) = child.stderr.take() {
                        let this = self.clone();
                        let id = id.clone();
                        std::thread::spawn(move || {
                            for_each_line(stderr, |line| this.log_stderr(&id, run, line));
                        });
                    }
                    // stdout only goes to the log (local programs print there);
                    // stderr's last line is what explains an exit.
                    if let Some(stdout) = child.stdout.take() {
                        let this = self.clone();
                        let id = id.clone();
                        std::thread::spawn(move || {
                            for_each_line(stdout, |line| this.log(&id, line));
                        });
                    }
                    let stale = {
                        let mut st = self.state.lock().unwrap();
                        match st.rt.get_mut(&id) {
                            Some(r) if r.generation == gen => {
                                r.child = Some(child);
                                None
                            }
                            _ => Some(child),
                        }
                    };
                    if let Some(mut c) = stale {
                        kill_child(&mut c);
                        return;
                    }
                    self.log(&id, format!("$ {}", preview(&def).unwrap_or_default()));
                    if !self.set_status(&id, gen, |s| {
                        s.state = "connecting";
                        s.message = None;
                        s.pid = Some(pid);
                        s.since = Some(now_ms());
                        s.retry_at = None;
                    }) {
                        return;
                    }

                    let probe = probe_addr(&def);
                    let mut up = false;
                    // Monitor loop.
                    loop {
                        std::thread::sleep(Duration::from_millis(300));
                        let (kicked_child, exited) = {
                            let mut st = self.state.lock().unwrap();
                            let Some(r) = st.rt.get_mut(&id) else { return };
                            if r.generation != gen {
                                return; // stop()/start() already killed the child
                            }
                            if r.kick {
                                r.kick = false;
                                backoff_idx = 0;
                                (r.child.take(), Some(RESTARTED.to_string()))
                            } else {
                                let msg = match r.child.as_mut().map(|c| c.try_wait()) {
                                    Some(Ok(Some(status))) => {
                                        r.child = None;
                                        let what = match status.code() {
                                            Some(c) => format!("exited with code {c}"),
                                            None => "terminated by a signal".to_string(),
                                        };
                                        Some(match r.last_err.take() {
                                            Some(l) => format!("{what}: {l}"),
                                            None => what,
                                        })
                                    }
                                    Some(Ok(None)) => None,
                                    Some(Err(e)) => {
                                        r.child = None;
                                        Some(e.to_string())
                                    }
                                    None => Some("process lost".into()),
                                };
                                (None, msg)
                            }
                        };
                        if let Some(mut c) = kicked_child {
                            kill_child(&mut c);
                        }
                        if let Some(msg) = exited {
                            break msg;
                        }
                        if !up {
                            let ready = match probe {
                                Some(addr) => {
                                    TcpStream::connect_timeout(&addr, Duration::from_millis(300))
                                        .is_ok()
                                }
                                None => started.elapsed() > Duration::from_secs(3),
                            };
                            if ready {
                                up = true;
                                if !self.set_status(&id, gen, |s| {
                                    s.state = "running";
                                    s.since = Some(now_ms());
                                }) {
                                    return;
                                }
                            }
                        }
                    }
                }
            };

            self.kick_dependents(&id);
            if started.elapsed() > Duration::from_secs(30) {
                backoff_idx = 0;
            }
            let delay = if exit_message == RESTARTED {
                0
            } else if let Some(&d) = BACKOFF.get(backoff_idx) {
                backoff_idx += 1;
                d
            } else {
                let n = BACKOFF.len();
                self.log(&id, format!("[sshy] {exit_message}; gave up after {n} retries"));
                self.set_status(&id, gen, |s| {
                    s.state = "error";
                    s.message = Some(format!("gave up after {n} retries: {exit_message}"));
                    s.pid = None;
                    s.retry_at = None;
                });
                return;
            };
            self.log(&id, format!("[sshy] {exit_message}; retrying in {delay}s"));
            if !self.set_status(&id, gen, |s| {
                s.state = "retrying";
                s.message = Some(exit_message);
                s.pid = None;
                s.retry_at = Some(now_ms() + delay * 1000);
                s.restarts += 1;
            }) {
                return;
            }

            // Interruptible wait.
            let deadline = Instant::now() + Duration::from_secs(delay);
            while Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(200));
                let mut st = self.state.lock().unwrap();
                let Some(r) = st.rt.get_mut(&id) else { return };
                if r.generation != gen {
                    return;
                }
                if r.kick {
                    r.kick = false;
                    backoff_idx = 0;
                    break;
                }
            }
        }
    }
}

impl Runtime {
    fn new(id: &str) -> Self {
        Self {
            generation: 0,
            child: None,
            kick: false,
            status: TunnelStatus::stopped(id),
            logs: VecDeque::new(),
            run: 0,
            last_err: None,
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
        assert!(load_defs(&path).is_empty());
        assert!(!path.exists());
        assert!(dir.join("tunnels.json.bad").exists());
        assert!(load_defs(&path).is_empty()); // missing file: nothing to load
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
    fn creates_windows_job_object() {
        assert!(win_job::JobObject::new().is_some());
    }
}
