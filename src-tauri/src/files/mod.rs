//! File browser backend: listing, previews, transfers, search and git for
//! this computer and ssh hosts. Connections are opened on demand (including
//! terminal file-link validation), and idle remote sessions are closed.

mod fs;
mod parse;
mod sftp;

use fs::{Fs, Hosts, Meta, R};
use parse::{Change, Collector, Commit, FileMatches};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tauri::ipc::{Channel, Response};

pub use fs::LOCAL;

/// Entries listed per directory.
const MAX_DIR_ENTRIES: usize = 2000;
/// Text previews read this much (and say so when the file is longer).
const MAX_TEXT_BYTES: usize = 512 * 1024;
/// Window checked for NUL bytes / invalid UTF-8 to call a file binary.
const BINARY_SNIFF_BYTES: usize = 8192;
/// Upper bound for media / raw reads into the webview.
const MAX_RAW_BYTES: u64 = 256 * 1024 * 1024;
/// Files opened with the system app are first copied over up to this size.
const MAX_OPEN_BYTES: u64 = 1024 * 1024 * 1024;
const MAX_FIND_PATHS: usize = 200_000;
const MAX_CHANGES: usize = 500;
const MAX_LOG_COMMITS: usize = 100;
const MAX_TRANSFER_FILES: usize = 20_000;
const GIT_TIMEOUT: Duration = Duration::from_secs(20);
const GIT_STATUS_TIMEOUT: Duration = Duration::from_secs(60);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(8);
const FIND_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_OUTPUT: usize = 32 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct Files {
    hosts: Arc<Hosts>,
    transfers: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>,
    search_gen: Arc<Mutex<HashMap<String, Arc<AtomicU64>>>>,
    cache_dir: Arc<Mutex<Option<PathBuf>>>,
}

impl Files {
    pub fn new(cache_dir: Option<PathBuf>) -> Self {
        let f = Files::default();
        *f.cache_dir.lock().unwrap() = cache_dir;
        let hosts = Arc::downgrade(&f.hosts);
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(15));
            let Some(hosts) = hosts.upgrade() else { break };
            hosts.reap();
        });
        f
    }

    pub fn on_resume(&self) {
        self.hosts.on_resume();
    }

    pub fn shutdown(&self) {
        for c in self.transfers.lock().unwrap().values() {
            c.store(true, Ordering::SeqCst);
        }
        for generation in self.search_gen.lock().unwrap().values() {
            generation.fetch_add(1, Ordering::SeqCst);
        }
        self.hosts.shutdown();
    }

    fn fs(&self, host: &str) -> R<Fs> {
        self.hosts.fs(host)
    }
}

/// Run blocking work off the main thread, keeping the host's session marked busy.
async fn blocking<T: Send + 'static>(files: &Files, host: &str, f: impl FnOnce(Fs) -> R<T> + Send + 'static) -> R<T> {
    let fs = files.fs(host)?;
    let busy = match &fs {
        Fs::Remote(r) => Some(r.busy()),
        Fs::Local => None,
    };
    let res = tauri::async_runtime::spawn_blocking(move || {
        let _busy = busy;
        f(fs)
    })
    .await
    .map_err(|e| e.to_string())?;
    res
}

fn ext_of(name: &str) -> String {
    name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// (kind, mime) for files previewed as media rather than text.
fn media_type(name: &str) -> Option<(&'static str, &'static str)> {
    Some(match ext_of(name).as_str() {
        "png" => ("image", "image/png"),
        "jpg" | "jpeg" => ("image", "image/jpeg"),
        "gif" => ("image", "image/gif"),
        "webp" => ("image", "image/webp"),
        "bmp" => ("image", "image/bmp"),
        "ico" => ("image", "image/x-icon"),
        "avif" => ("image", "image/avif"),
        "svg" => ("image", "image/svg+xml"),
        "mp4" | "m4v" => ("video", "video/mp4"),
        "webm" => ("video", "video/webm"),
        "ogv" => ("video", "video/ogg"),
        "mov" => ("video", "video/quicktime"),
        "mp3" => ("audio", "audio/mpeg"),
        "wav" => ("audio", "audio/wav"),
        "ogg" | "oga" | "opus" => ("audio", "audio/ogg"),
        "flac" => ("audio", "audio/flac"),
        "m4a" | "aac" => ("audio", "audio/mp4"),
        "weba" => ("audio", "audio/webm"),
        "pdf" => ("pdf", "application/pdf"),
        _ => return None,
    })
}

/// NUL bytes or invalid UTF-8 in the first BINARY_SNIFF_BYTES (a sequence cut
/// by the window's end doesn't count).
fn is_binary(data: &[u8]) -> bool {
    let head = &data[..data.len().min(BINARY_SNIFF_BYTES)];
    if head.contains(&0) {
        return true;
    }
    match std::str::from_utf8(head) {
        Ok(_) => false,
        Err(e) => e.error_len().is_some() || (head.len() < data.len() && e.valid_up_to() + 4 < head.len()),
    }
}

// ------------------------------------------------------------------ listing

#[derive(Serialize)]
pub struct Entry {
    name: String,
    path: String,
    dir: bool,
    size: u64,
    mtime: u64,
    hidden: bool,
    symlink: bool,
}

#[derive(Serialize)]
pub struct Crumb {
    label: String,
    path: String,
}

#[derive(Serialize)]
pub struct Listing {
    path: String,
    parent: Option<String>,
    crumbs: Vec<Crumb>,
    entries: Vec<Entry>,
    truncated: bool,
}

#[derive(Serialize)]
pub struct Stat {
    path: String,
    dir: bool,
    size: u64,
    mtime: u64,
}

#[tauri::command]
pub async fn files_home(files: tauri::State<'_, Files>, host: String) -> R<String> {
    blocking(&files, &host, |fs| fs.home()).await
}

/// The file panel shows `host` (None: closed). Its session stays open.
#[tauri::command]
pub fn files_visible(files: tauri::State<'_, Files>, host: Option<String>) {
    files.hosts.set_visible(host);
}

#[tauri::command]
pub async fn files_list(files: tauri::State<'_, Files>, host: String, path: String) -> R<Listing> {
    blocking(&files, &host, move |fs| {
        let path = fs.normalize(&fs.expand(&path)?);
        let (raw, truncated) = fs.list(&path, MAX_DIR_ENTRIES)?;
        let entries = raw
            .into_iter()
            .map(|(name, m): (String, Meta)| Entry {
                path: fs.join(&path, &name),
                hidden: name.starts_with('.'),
                name,
                dir: m.dir,
                size: m.size,
                mtime: m.mtime,
                symlink: m.symlink,
            })
            .collect();
        Ok(Listing {
            parent: fs.parent(&path).filter(|p| p != &path),
            crumbs: fs.crumbs(&path).into_iter().map(|(label, path)| Crumb { label, path }).collect(),
            path,
            entries,
            truncated,
        })
    })
    .await
}

/// Stat a path (with `~` expanded and `.`/`..` collapsed); None if it doesn't exist.
#[tauri::command]
pub async fn files_stat(files: tauri::State<'_, Files>, host: String, path: String) -> R<Option<Stat>> {
    blocking(&files, &host, move |fs| {
        let path = fs.normalize(&fs.expand(&path)?);
        match fs.stat(&path) {
            Ok(m) => Ok(Some(Stat { path, dir: m.dir, size: m.size, mtime: m.mtime })),
            Err(e) => match &fs {
                Fs::Remote(r) if !r.connected() => Err(e),
                _ => Ok(None),
            },
        }
    })
    .await
}

/// Stat many paths in one round-trip (used to validate terminal file links).
#[tauri::command]
pub async fn files_stat_many(files: tauri::State<'_, Files>, host: String, paths: Vec<String>) -> R<Vec<Option<Stat>>> {
    if paths.len() > 64 {
        return Err("at most 64 paths per stat request".into());
    }
    blocking(&files, &host, move |fs| {
        let res = fs.stat_many(&paths)?;
        Ok(res
            .into_iter()
            .map(|o| o.map(|(path, m)| Stat { path, dir: m.dir, size: m.size, mtime: m.mtime }))
            .collect())
    })
    .await
}

/// Which of `names` already exist in `dir`.
#[tauri::command]
pub async fn files_exists(files: tauri::State<'_, Files>, host: String, dir: String, names: Vec<String>) -> R<Vec<String>> {
    blocking(&files, &host, move |fs| existing_names(&fs, &dir, &names)).await
}

fn existing_names(fs: &Fs, dir: &str, names: &[String]) -> R<Vec<String>> {
    let mut found = Vec::new();
    for batch in names.chunks(64) {
        for name in batch {
            check_name(name)?;
        }
        found.extend(fs.exists_many(dir, batch)?);
    }
    Ok(found)
}

fn check_name(name: &str) -> R<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) || name.chars().any(char::is_control) {
        return Err(format!("invalid name: {name}"));
    }
    #[cfg(windows)]
    if name.contains(':') || name.ends_with(['.', ' ']) {
        return Err(format!("invalid name: {name}"));
    }
    Ok(())
}

#[tauri::command]
pub async fn files_mkdir(files: tauri::State<'_, Files>, host: String, dir: String, name: String) -> R<String> {
    check_name(&name)?;
    blocking(&files, &host, move |fs| {
        let p = fs.join(&dir, &name);
        if fs.exists(&p)? {
            return Err(format!("{name} already exists"));
        }
        fs.mkdir(&p)?;
        Ok(p)
    })
    .await
}

// ------------------------------------------------------------------ preview

#[derive(Serialize)]
pub struct Preview {
    path: String,
    name: String,
    size: u64,
    mtime: u64,
    /// text | image | video | audio | pdf | binary
    kind: &'static str,
    mime: Option<&'static str>,
    text: Option<String>,
    truncated: bool,
    tail: bool,
}

/// Skip a partial UTF-8 sequence (and partial first line) at the start of a tail slice.
fn trim_tail_start(data: &[u8]) -> &[u8] {
    let mut i = 0;
    while i < data.len() && (data[i] & 0xC0) == 0x80 {
        i += 1;
    }
    let slice = &data[i..];
    if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
        if nl + 1 < slice.len() {
            return &slice[nl + 1..];
        }
    }
    slice
}

// The extra byte is the one just before the requested window.
fn tail_window(data: &[u8]) -> &[u8] {
    match data.split_first() {
        Some((b'\n', rest)) => rest,
        Some((_, rest)) => trim_tail_start(rest),
        None => data,
    }
}

fn regular_file(fs: &Fs, path: &str) -> R<Meta> {
    let m = fs.stat(path)?;
    if !m.regular {
        return Err(format!("not a regular file: {path}"));
    }
    Ok(m)
}

fn read_limit(m: &Meta, max: usize) -> usize {
    // Virtual files (e.g. /proc/cpuinfo) may be readable despite a size of 0.
    if m.size_known && m.size > 0 { m.size.min(max as u64) as usize } else { max }
}

#[tauri::command]
pub async fn files_read(files: tauri::State<'_, Files>, host: String, path: String, tail: Option<bool>) -> R<Preview> {
    let want_tail = tail.unwrap_or(false);
    blocking(&files, &host, move |fs| {
        let m = regular_file(&fs, &path)?;
        let name = fs.file_name(&path);
        let mut p = Preview {
            path: path.clone(),
            name,
            size: m.size,
            mtime: m.mtime,
            kind: "binary",
            mime: None,
            text: None,
            truncated: false,
            tail: false,
        };
        if let Some((kind, mime)) = media_type(&p.name) {
            p.kind = kind;
            p.mime = Some(mime);
            return Ok(p);
        }
        if want_tail && m.size_known && m.size > MAX_TEXT_BYTES as u64 {
            let data = fs.read_tail(&path, m.size, MAX_TEXT_BYTES + 1)?;
            let slice = tail_window(&data);
            if is_binary(slice) {
                return Ok(p);
            }
            p.truncated = true;
            p.tail = true;
            p.kind = "text";
            p.text = Some(String::from_utf8_lossy(slice).into_owned());
            return Ok(p);
        }
        let data = fs.read_head(&path, read_limit(&m, MAX_TEXT_BYTES + 1))?;
        if is_binary(&data) {
            return Ok(p);
        }
        p.truncated = data.len() > MAX_TEXT_BYTES;
        let data = &data[..data.len().min(MAX_TEXT_BYTES)];
        p.kind = "text";
        p.text = Some(String::from_utf8_lossy(data).into_owned());
        Ok(p)
    })
    .await
}

/// A whole file's bytes (media previews), refusing anything above `max`.
#[tauri::command]
pub async fn files_raw(files: tauri::State<'_, Files>, host: String, path: String, max: u64) -> R<Response> {
    let max = max.min(MAX_RAW_BYTES);
    blocking(&files, &host, move |fs| {
        let m = regular_file(&fs, &path)?;
        if m.size > max {
            return Err(format!("file is larger than {} MB", max / (1024 * 1024)));
        }
        let data = fs.read_head(&path, read_limit(&m, max as usize).saturating_add(1))?;
        if data.len() as u64 > max {
            return Err(format!("file is larger than {} MB", max / (1024 * 1024)));
        }
        if m.size_known && m.size > 0 && data.len() as u64 != m.size {
            return Err(format!("file size changed: {path}"));
        }
        Ok(Response::new(data))
    })
    .await
}

/// Open a file with the system's default app (remote files are copied to
/// the cache first).
#[tauri::command]
pub async fn files_open_local(app: tauri::AppHandle, files: tauri::State<'_, Files>, host: String, path: String) -> R<()> {
    use tauri_plugin_opener::OpenerExt;
    let cache = files.cache_dir.lock().unwrap().clone();
    let local = blocking(&files, &host, move |fs| {
        let m = regular_file(&fs, &path)?;
        if fs.is_local() {
            return Ok(path);
        }
        transfer::cache_file(&fs, path, m, cache.ok_or("no cache directory")?)
    })
    .await?;
    app.opener().open_path(local, None::<&str>).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------- transfers

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum TransferEvent {
    #[serde(rename_all = "camelCase")]
    Progress { done: u64, total: u64, files: usize, file: String },
    Done,
    Error { message: String },
}

mod transfer;

/// Copy `sources` (files or folders on `from`) into the folder `dest_dir`
/// on `to`; `dest_name` renames a single source. Only `approved` top-level
/// names (including the contents of approved directories) may be replaced.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn files_transfer(
    files: tauri::State<'_, Files>,
    id: String,
    from: String,
    to: String,
    sources: Vec<String>,
    dest_dir: String,
    dest_name: Option<String>,
    approved: Vec<String>,
    on_event: Channel<TransferEvent>,
) -> R<()> {
    let res = async {
        let src = files.fs(&from)?;
        let dst = files.fs(&to)?;
        if !src.is_local() && !dst.is_local() {
            return Err("one side of a transfer must be local".into());
        }
        let registration = transfer::Registration::new(&files, id)?;
        let remote = if from == LOCAL { &to } else { &from };
        let ev = on_event.clone();
        blocking(&files, remote, move |_| {
            let transfer = transfer::Transfer { src: &src, dst: &dst, cancel: &registration.cancel };
            transfer.run(sources, &dest_dir, dest_name, approved, &|event| {
                let _ = ev.send(event);
            })
        })
        .await
    }
    .await;
    let _ = on_event.send(match &res {
        Ok(()) => TransferEvent::Done,
        Err(e) => TransferEvent::Error { message: e.clone() },
    });
    res
}

#[tauri::command]
pub fn files_cancel(files: tauri::State<'_, Files>, id: String) {
    if let Some(c) = files.transfers.lock().unwrap().get(&id) {
        c.store(true, Ordering::SeqCst);
    }
}

// ------------------------------------------------------------------- search

#[derive(Serialize)]
pub struct FindResult {
    /// Paths relative to the root, with `/` separators.
    paths: Vec<String>,
    truncated: bool,
}

fn find_result(out: fs::ExecOut) -> R<FindResult> {
    if out.timed_out {
        return Err("file indexing timed out".into());
    }
    if !out.ok() && !out.truncated && out.stdout.is_empty() {
        return Err(out.error());
    }
    let mut result = FindResult { paths: Vec::new(), truncated: out.truncated || !out.ok() };
    for record in out.stdout.split_inclusive(|&b| b == 0) {
        let Some(name) = record.strip_suffix(&[0]) else { result.truncated = true; break };
        if result.paths.len() == MAX_FIND_PATHS {
            result.truncated = true;
            break;
        }
        if !name.is_empty() {
            result.paths.push(String::from_utf8_lossy(name).trim_start_matches("./").to_string());
        }
    }
    Ok(result)
}

const SKIP_DIRS: &[&str] = &[".git", "node_modules", "__pycache__", ".venv", "venv", ".cache", "target", ".mypy_cache", ".tox"];

fn walk_local(root: &std::path::Path, rel: &str, depth: usize, out: &mut FindResult) -> std::io::Result<()> {
    if depth > 12 {
        out.truncated = true;
        return Ok(());
    }
    for e in std::fs::read_dir(root.join(rel))? {
        let Ok(e) = e else { out.truncated = true; continue };
        let name = e.file_name().to_string_lossy().into_owned();
        let p = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let Ok(ft) = e.file_type() else { out.truncated = true; continue };
        if ft.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) && walk_local(root, &p, depth + 1, out).is_err() {
                out.truncated = true;
            }
        } else {
            out.paths.push(p);
        }
        if out.paths.len() >= MAX_FIND_PATHS {
            out.truncated = true;
            break;
        }
    }
    Ok(())
}

/// File paths under `root` for fuzzy finding: tracked and untracked files of
/// a git repository, otherwise a walk that skips VCS / dependency folders.
#[tauri::command]
pub async fn files_find(files: tauri::State<'_, Files>, host: String, root: String) -> R<FindResult> {
    blocking(&files, &host, move |fs| {
        let root = fs.expand(&root)?;
        let argv: Vec<String> = ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"].map(String::from).to_vec();
        let out = fs.exec(&root, &argv, FIND_TIMEOUT, MAX_OUTPUT, &|| false)?;
        if out.ok() || out.truncated || out.timed_out {
            find_result(out)
        } else if fs.is_local() {
            let mut result = FindResult { paths: Vec::new(), truncated: false };
            walk_local(std::path::Path::new(&root), "", 0, &mut result).map_err(|e| e.to_string())?;
            Ok(result)
        } else {
            let mut argv: Vec<String> = vec!["find".into(), ".".into(), "-maxdepth".into(), "12".into(), "(".into()];
            for (i, d) in SKIP_DIRS.iter().enumerate() {
                if i > 0 {
                    argv.push("-o".into());
                }
                argv.extend(["-name".into(), d.to_string()]);
            }
            argv.extend([")", "-prune", "-o", "-type", "f", "-print0"].map(String::from));
            find_result(fs.exec(&root, &argv, FIND_TIMEOUT, MAX_OUTPUT, &|| false)?)
        }
    })
    .await
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchOpts {
    query: String,
    regex: bool,
    case_sensitive: bool,
    word: bool,
    include: Vec<String>,
    exclude: Vec<String>,
}

#[derive(Serialize)]
pub struct SearchResult {
    files: Vec<FileMatches>,
    total: usize,
    /// limit | timeout | cancelled
    reason: Option<&'static str>,
    /// Tool diagnostic when some files could not be searched (exit 2).
    #[serde(skip_serializing_if = "Option::is_none")]
    warning: Option<String>,
    tool: &'static str,
}

fn rg_args(o: &SearchOpts) -> Vec<String> {
    // Ask both tools for one extra match to detect per-file truncation.
    let count = (parse::MAX_PER_FILE + 1).to_string();
    let mut a: Vec<String> = [
        "rg", "--json", "--no-config", "--hidden", "--glob", "!.git", "--max-count", &count, "--max-filesize", "1M",
    ]
    .map(String::from)
    .to_vec();
    a.push(if o.case_sensitive { "--case-sensitive" } else { "--ignore-case" }.into());
    if !o.regex {
        a.push("--fixed-strings".into());
    }
    if o.word {
        a.push("--word-regexp".into());
    }
    for g in &o.include {
        a.extend(["--glob".into(), g.clone()]);
    }
    for g in &o.exclude {
        a.extend(["--glob".into(), format!("!{g}")]);
    }
    a.extend(["--regexp".into(), o.query.clone(), "--".into(), ".".into()]);
    a
}

fn grep_args(o: &SearchOpts) -> Vec<String> {
    let count = (parse::MAX_PER_FILE + 1).to_string();
    let mut a: Vec<String> = ["grep", "-rIn", "--null", "-m", &count, "--exclude-dir=.git"].map(String::from).to_vec();
    if !o.case_sensitive {
        a.push("-i".into());
    }
    a.push(if o.regex { "-E" } else { "-F" }.into());
    if o.word {
        a.push("-w".into());
    }
    for g in &o.include {
        a.push(format!("--include={g}"));
    }
    for g in &o.exclude {
        a.push(format!("--exclude={g}"));
    }
    a.extend(["-e".into(), o.query.clone(), "--".into(), ".".into()]);
    a
}

/// Highlight ranges for grep results (grep can't report them). Word mode
/// keeps matches not touching other word characters, like `grep -w`.
fn highlight_ranges(re: &regex::Regex, word: bool, text: &str, stop: &dyn Fn() -> bool) -> Vec<(usize, usize)> {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    re.find_iter(text)
        .take_while(|_| !stop())
        .filter(|m| !word || (!is_word(text[..m.start()].chars().next_back()) && !is_word(text[m.end()..].chars().next())))
        .take(parse::MAX_PREVIEW_CHARS)
        .map(|m| (m.start(), m.end()))
        .collect()
}

fn matcher(o: &SearchOpts) -> Option<regex::Regex> {
    let pat = if o.regex { o.query.clone() } else { regex::escape(&o.query) };
    regex::RegexBuilder::new(&pat).case_insensitive(!o.case_sensitive).build().ok()
}

fn split_globs(v: Vec<String>) -> Vec<String> {
    v.iter().flat_map(|s| s.split(',')).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect()
}

#[tauri::command]
pub fn files_cancel_search(files: tauri::State<'_, Files>, host: String) {
    if let Some(gen) = files.search_gen.lock().unwrap().get(&host) {
        gen.fetch_add(1, Ordering::SeqCst);
    }
}

fn empty_search(reason: &'static str, tool: &'static str) -> SearchResult {
    SearchResult { files: Vec::new(), total: 0, reason: Some(reason), warning: None, tool }
}

fn search_result(
    out: &fs::ExecOut,
    tool: &'static str,
    opts: &SearchOpts,
    cancel: &dyn Fn() -> bool,
    deadline: std::time::Instant,
) -> R<SearchResult> {
    if out.cancelled || cancel() {
        return Ok(empty_search("cancelled", tool));
    }
    // A remote shell failing `cd` may also return 1, but with a diagnostic.
    if !out.timed_out && !out.truncated {
        match out.code {
            Some(0 | 2) => {}
            Some(1) if out.stderr.trim().is_empty() => {}
            Some(127) => return Err("searching needs ripgrep (rg) or grep on this host".into()),
            _ => return Err(out.error()),
        }
    }
    if std::time::Instant::now() >= deadline {
        return Ok(empty_search("timeout", tool));
    }
    let stop = || cancel() || std::time::Instant::now() >= deadline;
    let mut c = Collector::default();
    if tool == "grep" {
        let re = matcher(opts);
        parse::parse_grep(&out.stdout, &mut c, &stop, &|t| {
            re.as_ref().map(|r| highlight_ranges(r, opts.word, t, &stop)).unwrap_or_default()
        });
    } else {
        parse::parse_rg(&out.stdout, &mut c, &stop)?;
    }
    if cancel() {
        return Ok(empty_search("cancelled", tool));
    }
    // Both tools can report unreadable files alongside useful matches.
    let warning = if out.code == Some(2) {
        if c.total == 0 {
            return Err(out.error());
        }
        Some(out.error())
    } else {
        None
    };
    let reason = if out.timed_out || std::time::Instant::now() >= deadline {
        Some("timeout")
    } else if c.limited || out.truncated {
        Some("limit")
    } else {
        None
    };
    Ok(SearchResult { files: c.files, total: c.total, reason, warning, tool })
}

/// Content search under `root` with ripgrep (grep when rg is missing). A new
/// search on the same host stops the previous one.
#[tauri::command]
pub async fn files_search(files: tauri::State<'_, Files>, host: String, root: String, opts: SearchOpts) -> R<SearchResult> {
    let (gen, me) = {
        let mut searches = files.search_gen.lock().unwrap();
        let gen = searches.entry(host.clone()).or_default();
        (gen.clone(), gen.fetch_add(1, Ordering::SeqCst) + 1)
    };
    let mut opts = opts;
    opts.include = split_globs(opts.include);
    opts.exclude = split_globs(opts.exclude);
    if opts.query.is_empty() || opts.query.len() > 1000 {
        return Err("invalid query".into());
    }
    blocking(&files, &host, move |fs| {
        // Fs::exec buffers stdout. Give search its own smaller byte budget,
        // and share one deadline across both tools and record parsing.
        const SEARCH_OUTPUT: usize = 8 * 1024 * 1024;
        let deadline = std::time::Instant::now() + SEARCH_TIMEOUT;
        // Leave time to parse buffered records even when the child times out.
        let exec_deadline = deadline - Duration::from_millis(250);
        let cancel = || gen.load(Ordering::SeqCst) != me;
        if cancel() {
            return Ok(empty_search("cancelled", "rg"));
        }
        let root = fs.expand(&root)?;
        if !fs.stat(&root)?.dir {
            return Err("search root is not a directory".into());
        }
        let mut tool = "rg";
        let out = loop {
            if cancel() {
                return Ok(empty_search("cancelled", tool));
            }
            let left = exec_deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Ok(empty_search("timeout", tool));
            }
            let args = if tool == "rg" { rg_args(&opts) } else { grep_args(&opts) };
            let out = fs.exec(&root, &args, left, SEARCH_OUTPUT, &cancel)?;
            if tool == "rg" && out.missing() {
                tool = "grep";
                continue;
            }
            break out;
        };
        let mut result = search_result(&out, tool, &opts, &cancel, deadline)?;
        for f in &mut result.files {
            f.path = fs.join(&root, &f.rel);
        }
        if cancel() {
            return Ok(empty_search("cancelled", tool));
        }
        Ok(result)
    })
    .await
}

// ---------------------------------------------------------------------- git

fn git(args: &[&str]) -> Vec<String> {
    std::iter::once("git").chain(args.iter().copied()).map(String::from).collect()
}

fn git_output(out: &fs::ExecOut) -> R<()> {
    if out.missing() {
        Err("git is not installed on this host".into())
    } else if out.truncated {
        Err("git output too large".into())
    } else if !out.ok() {
        Err(out.error())
    } else {
        Ok(())
    }
}

/// Repository root and prefix of `dir`, or None outside a repository.
fn git_root(fs: &Fs, dir: &str) -> R<Option<(String, String)>> {
    let out = fs.exec(dir, &git(&["rev-parse", "--show-toplevel", "--show-prefix"]), GIT_TIMEOUT, 64 * 1024, &|| false)?;
    if out.code == Some(128) && out.stderr.contains("not a git repository") {
        return Ok(None);
    }
    git_output(&out)?;
    let text = out.stdout_str();
    let (root, prefix) = text.split_once('\n').ok_or("invalid git root")?;
    let root = root.trim_end_matches('\r');
    // Git for Windows prints C:/x/y.
    let root = if cfg!(windows) && fs.is_local() { root.replace('/', "\\") } else { root.to_string() };
    Ok(Some((root, prefix.trim_end_matches(['\r', '\n']).to_string())))
}

/// A deleted file may have taken its parent directories with it. Use Git's
/// prefix for the surviving ancestor (including through symlinked roots).
fn git_file(fs: &Fs, path: &str) -> R<(String, String)> {
    let mut dir = fs.parent(path).ok_or("invalid path")?;
    let mut rel = fs.file_name(path);
    while !fs.exists(&dir)? {
        rel = format!("{}/{rel}", fs.file_name(&dir));
        dir = fs.parent(&dir).ok_or("no existing parent directory")?;
    }
    let (root, prefix) = git_root(fs, &dir)?.ok_or("not a git repository")?;
    Ok((root, format!("{prefix}{rel}")))
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitStatus {
    /// Repository root (None: not a git repository).
    root: Option<String>,
    branch: Option<String>,
    upstream: Option<String>,
    ahead: u32,
    behind: u32,
    changes: Vec<Change>,
    truncated: bool,
}

#[tauri::command]
pub async fn git_status(files: tauri::State<'_, Files>, host: String, path: String) -> R<GitStatus> {
    blocking(&files, &host, move |fs| {
        let dir = fs.expand(&path)?;
        let mut st = GitStatus { root: None, branch: None, upstream: None, ahead: 0, behind: 0, changes: Vec::new(), truncated: false };
        let Some((root, _)) = git_root(&fs, &dir)? else { return Ok(st) };
        let out = fs.exec(
            &root,
            &git(&["--no-optional-locks", "-c", "core.quotepath=off", "status", "--porcelain=v1", "-z", "--branch", "--untracked-files=all"]),
            GIT_STATUS_TIMEOUT,
            MAX_OUTPUT,
            &|| false,
        )?;
        git_output(&out)?;
        let (b, mut changes) = parse::parse_status(&out.stdout_str());
        st.truncated = changes.len() > MAX_CHANGES;
        changes.truncate(MAX_CHANGES);
        split_git_changes(&fs, &root, &mut changes)?;
        for c in &mut changes {
            c.path = fs.join(&root, &c.rel);
        }
        st.branch = b.branch;
        st.upstream = b.upstream;
        st.ahead = b.ahead;
        st.behind = b.behind;
        st.changes = changes;
        st.root = Some(root);
        Ok(st)
    })
    .await
}

// Mixed changes get one record per existing UI group, with counts matching
// the actual comparison. The 500-file limit is applied before splitting.
fn split_git_changes(fs: &Fs, root: &str, changes: &mut Vec<Change>) -> R<()> {
    for i in 0..changes.len() {
        let c = &mut changes[i];
        if c.staged && c.unstaged && c.status != 'U' {
            c.unstaged = false;
            let mut worktree = c.clone();
            worktree.staged = false;
            worktree.unstaged = true;
            worktree.status = c.worktree_status;
            worktree.from = None;
            changes.push(worktree);
        }
    }
    for staged in [true, false] {
        let applicable = |c: &Change| c.staged == staged && !matches!(c.status, '?' | 'U');
        if !changes.iter().any(applicable) { continue; }
        let mut args = git(&["--no-optional-locks", "diff", "--numstat", "-z"]);
        if staged { args.push("--cached".into()); }
        args.push("--".into());
        let num = fs.exec(root, &args, GIT_STATUS_TIMEOUT, MAX_OUTPUT, &|| false)?;
        git_output(&num)?;
        let counts: HashMap<_, _> = parse::parse_numstat(&num.stdout_str())
            .into_iter().map(|(p, a, r)| (p, (a, r))).collect();
        for c in changes.iter_mut().filter(|c| applicable(c)) {
            if let Some(&(a, r)) = counts.get(&c.rel) {
                c.added = a;
                c.removed = r;
            }
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GitDiff {
    /// added | deleted | modified | unchanged | untracked
    status: &'static str,
    old: String,
    new: String,
    binary: bool,
    too_large: bool,
}

/// Only an all-zero object ID from a raw diff denotes an absent side.
fn blob(fs: &Fs, root: &str, id: &str) -> R<Option<Vec<u8>>> {
    if !valid_commit(id) {
        return Err("invalid git object id".into());
    }
    if id.bytes().all(|b| b == b'0') {
        return Ok(None);
    }
    let out = fs.exec(root, &git(&["cat-file", "blob", id]), GIT_TIMEOUT, MAX_TEXT_BYTES + 1, &|| false)?;
    if !out.truncated {
        git_output(&out)?;
    }
    Ok(Some(out.stdout))
}

fn unborn_head(fs: &Fs, root: &str) -> R<bool> {
    let head = fs.exec(root, &git(&["rev-parse", "--verify", "--quiet", "HEAD"]), GIT_TIMEOUT, 1024, &|| false)?;
    Ok(head.code == Some(1) && head.stderr.trim().is_empty())
}

/// Resolve HEAD without treating failed cat-file reads as missing paths.
/// Only consult the index for a rename source / staged addition, never for
/// the new contents. A pathspec on the diff would hide the rename source.
fn head_blob(fs: &Fs, root: &str, rel: &str) -> R<(Option<Vec<u8>>, bool)> {
    let tree = fs.exec(root, &git(&["--literal-pathspecs", "ls-tree", "-z", "HEAD", "--", rel]), GIT_TIMEOUT, 64 * 1024, &|| false)?;
    // An unborn branch has no HEAD; diff --cached compares to an empty tree.
    if tree.code != Some(128) || !unborn_head(fs, root)? {
        git_output(&tree)?;
        if !tree.stdout.is_empty() {
            let record = tree.stdout_str();
            let (meta, _) = record.split_once('\t').ok_or("invalid git tree entry")?;
            let id = meta.split_whitespace().nth(2).ok_or("missing git object id")?;
            return Ok((blob(fs, root, id)?, false));
        }
    }
    let staged = fs.exec(root, &git(&["diff", "--cached", "--raw", "--no-abbrev", "-M", "-z", "--"]), GIT_TIMEOUT, MAX_OUTPUT, &|| false)?;
    git_output(&staged)?;
    match parse::diff_objects(&staged.stdout_str(), rel) {
        Some(('R' | 'C', old, _)) => Ok((blob(fs, root, old)?, false)),
        Some(('A', _, _)) => Ok((None, true)),
        _ => Ok((None, false)),
    }
}

fn valid_commit(c: &str) -> bool {
    (4..=64).contains(&c.len()) && c.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A file against HEAD, or (with `commit` and the file's repository path
/// `repo_path` in it) that commit against its parent. Both texts are returned;
/// the diff is computed in the webview.
#[tauri::command]
pub async fn git_diff(
    files: tauri::State<'_, Files>,
    host: String,
    path: String,
    commit: Option<String>,
    repo_path: Option<String>,
    staged: Option<bool>,
) -> R<GitDiff> {
    blocking(&files, &host, move |fs| file_diff(&fs, &path, commit.as_deref(), repo_path.as_deref(), staged)).await
}

fn file_diff(fs: &Fs, path: &str, commit: Option<&str>, repo_path: Option<&str>, staged: Option<bool>) -> R<GitDiff> {
    let path = fs.expand(path)?;
    let (root, rel) = git_file(fs, &path)?;
    let (old, new, added) = if let Some(c) = commit {
        if !valid_commit(c) {
            return Err("invalid commit".into());
        }
        let rp = repo_path.ok_or("missing path")?;
        // Keep both paths in scope for rename detection. --root gives a
        // genuine addition for a first commit, without probing a missing ^.
        let args = git(&["diff-tree", "--root", "--no-commit-id", "--diff-merges=first-parent", "-r", "-M", "--raw", "--no-abbrev", "-z", c, "--"]);
        let out = fs.exec(&root, &args, GIT_TIMEOUT, MAX_OUTPUT, &|| false)?;
        git_output(&out)?;
        let raw = out.stdout_str();
        let (_, from, to) = parse::diff_objects(&raw, rp).ok_or("file not changed in this commit")?;
        (blob(fs, &root, from)?, blob(fs, &root, to)?, true)
    } else if staged == Some(true) {
        let args = git(&["diff", "--cached", "--raw", "--no-abbrev", "-M", "-z", "--"]);
        let out = fs.exec(&root, &args, GIT_TIMEOUT, MAX_OUTPUT, &|| false)?;
        git_output(&out)?;
        let raw = out.stdout_str();
        let (_, from, to) = parse::diff_objects(&raw, &rel).ok_or("no staged change for this file")?;
        (blob(fs, &root, from)?, blob(fs, &root, to)?, true)
    } else {
        let (old, staged_add) = if staged == Some(false) {
            let args = git(&["--literal-pathspecs", "ls-files", "--stage", "-z", "--", &rel]);
            let out = fs.exec(&root, &args, GIT_TIMEOUT, 64 * 1024, &|| false)?;
            git_output(&out)?;
            let text = out.stdout_str();
            let id = text.split_whitespace().nth(1).ok_or("file no longer in the index")?;
            (blob(fs, &root, id)?, false)
        } else {
            head_blob(fs, &root, &rel)?
        };
        let new = match fs.stat(&path) {
            Ok(m) if !m.regular => return Err("not a regular file".into()),
            Ok(_) => Some(fs.read_head(&path, MAX_TEXT_BYTES + 1)?),
            Err(e) if fs.exists(&path)? => return Err(e),
            Err(_) => None,
        };
        (old, new, staged_add)
    };
    let status = match (&old, &new) {
        (None, None) => return Err("file not found".into()),
        (None, Some(_)) if added => "added",
        (None, Some(_)) => "untracked",
        (Some(_), None) => "deleted",
        (Some(o), Some(n)) if commit.is_none() && o == n => "unchanged",
        _ => "modified",
    };
    let (old, new) = (old.unwrap_or_default(), new.unwrap_or_default());
    let too_large = old.len() > MAX_TEXT_BYTES || new.len() > MAX_TEXT_BYTES;
    let binary = is_binary(&old) || is_binary(&new);
    let text = |b: Vec<u8>| if too_large || binary { String::new() } else { String::from_utf8_lossy(&b).into_owned() };
    Ok(GitDiff { status, old: text(old), new: text(new), binary, too_large })
}

/// History of one file (follows renames).
#[tauri::command]
pub async fn git_log(files: tauri::State<'_, Files>, host: String, path: String) -> R<Vec<Commit>> {
    blocking(&files, &host, move |fs| file_log(&fs, &path)).await
}

fn file_log(fs: &Fs, path: &str) -> R<Vec<Commit>> {
    let (root, rel) = git_file(fs, &fs.expand(path)?)?;
    let n = format!("-n{}", MAX_LOG_COMMITS);
    let args = git(&[
        "--literal-pathspecs", "log", "--follow", &n, "--name-only", "-z",
        "--format=%x00%H%x00%h%x00%an%x00%at%x00%s", "--", &rel,
    ]);
    let out = fs.exec(&root, &args, GIT_TIMEOUT, MAX_OUTPUT, &|| false)?;
    if out.code == Some(128) && unborn_head(fs, &root)? {
        return Ok(Vec::new());
    }
    git_output(&out)?;
    Ok(parse::parse_log(&out.stdout_str()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn binary_sniff() {
        assert!(!is_binary(b"hello\n"));
        assert!(is_binary(b"a\0b"));
        assert!(is_binary(&[0xff, 0xfe, b'a']));
        // A multi-byte character cut by the read limit is still text.
        let mut s = "é".repeat(10).into_bytes();
        s.pop();
        assert!(!is_binary(&s));
        assert!(!is_binary(&[]));
    }

    #[test]
    fn tail_trim() {
        assert_eq!(trim_tail_start(b"artial\nline2\nline3\n"), b"line2\nline3\n");
        // Cut mid UTF-8 char before newline
        assert_eq!(trim_tail_start(b"\x80\x80abc\nfull\n"), b"full\n");
        // Single long line with no internal newline: skips only continuation bytes
        assert_eq!(trim_tail_start(b"\x80ok\n"), b"ok\n");
        assert_eq!(trim_tail_start(b"\x80\xbfhello"), b"hello");
    }

    #[test]
    fn preview_size_limits_allow_zero_length_virtual_files() {
        let mut m = Meta { size_known: true, ..Meta::default() };
        assert_eq!(read_limit(&m, 512), 512);
        m.size = 200;
        assert_eq!(read_limit(&m, 512), 200);
        assert_eq!(read_limit(&m, 100), 100);
    }

    #[test]
    fn media_types() {
        assert_eq!(media_type("A.PNG").unwrap().0, "image");
        assert_eq!(media_type("x.mp4").unwrap().1, "video/mp4");
        assert_eq!(media_type("doc.pdf").unwrap().0, "pdf");
        assert!(media_type("main.rs").is_none());
        assert!(media_type("Makefile").is_none());
    }

    fn search_opts() -> SearchOpts {
        SearchOpts {
            query: "hit".into(), regex: false, case_sensitive: true, word: false, include: vec![], exclude: vec![],
        }
    }

    #[test]
    fn search_keeps_complete_matches_on_error_and_timeout() {
        let rg = r#"{"type":"match","data":{"path":{"text":"./a"},"lines":{"text":"hit"},"line_number":1}}"#;
        let opts = search_opts();
        for (tool, record, tail) in [("rg", rg, "{\"type\":"), ("grep", "./a\x001:hit", "./b\x002:hi")] {
            let deadline = std::time::Instant::now() + SEARCH_TIMEOUT;
            let mut out = fs::ExecOut {
                code: Some(2), stdout: format!("{record}\n").into_bytes(), stderr: "permission denied".into(),
                truncated: false, timed_out: false, cancelled: false,
            };
            let result = search_result(&out, tool, &opts, &|| false, deadline).unwrap();
            assert_eq!(result.total, 1);
            assert_eq!(result.warning.as_deref(), Some("permission denied"));
            assert_eq!(result.reason, None);

            out.stdout.extend_from_slice(tail.as_bytes());
            out.code = None;
            out.timed_out = true;
            let result = search_result(&out, tool, &opts, &|| false, deadline).unwrap();
            assert_eq!(result.reason, Some("timeout"));
            assert_eq!(result.total, 1);
            assert_eq!(result.files[0].matches[0].text, "hit");
            assert!(result.warning.is_none());

            let cancelled = search_result(&out, tool, &opts, &|| true, deadline).unwrap();
            assert_eq!(cancelled.reason, Some("cancelled"));
            assert!(cancelled.files.is_empty());
            out.timed_out = false;
            out.truncated = true;
            let expired = search_result(&out, tool, &opts, &|| false, std::time::Instant::now()).unwrap();
            assert_eq!(expired.reason, Some("timeout"));
            assert!(expired.files.is_empty());
            let limited = search_result(&out, tool, &opts, &|| false, deadline).unwrap();
            assert_eq!(limited.reason, Some("limit"));
            assert_eq!(limited.total, 1);
        }
    }

    #[test]
    fn search_errors_and_partial_index() {
        let opts = search_opts();
        let deadline = std::time::Instant::now() + SEARCH_TIMEOUT;
        let search = |out: &fs::ExecOut| search_result(out, "rg", &opts, &|| false, deadline);
        let mut out = fs::ExecOut {
            code: Some(1), stdout: Vec::new(), stderr: String::new(), truncated: false, timed_out: false, cancelled: false,
        };
        assert!(search(&out).is_ok());
        out.stderr = "cd: no such directory".into();
        assert_eq!(search(&out).err().unwrap(), out.stderr);
        out.code = Some(2);
        out.stdout = b"{\"type\":\"summary\",\"data\":{}}\n".to_vec();
        out.stderr = "invalid regex".into();
        assert_eq!(search(&out).err().unwrap(), out.stderr);
        out.stderr.clear();
        for code in [Some(2), Some(126), Some(127), None] {
            out.code = code;
            assert!(search(&out).is_err());
        }
        out.truncated = true;
        out.stdout = b"./a\0b\0cut".to_vec();
        let result = find_result(out).unwrap();
        assert_eq!(result.paths, ["a", "b"]);
        assert!(result.truncated);
        let timeout = fs::ExecOut {
            code: None, stdout: b"a\0".to_vec(), stderr: String::new(), truncated: false, timed_out: true, cancelled: false,
        };
        assert!(git_output(&timeout).is_err());
        assert!(find_result(timeout).is_err());
    }

    #[test]
    fn search_command_lines() {
        let o = SearchOpts {
            query: "-foo".into(),
            regex: false,
            case_sensitive: false,
            word: true,
            include: vec!["*.rs".into()],
            exclude: vec!["target".into()],
        };
        let rg = rg_args(&o);
        assert!(rg.ends_with(&["--regexp".into(), "-foo".into(), "--".into(), ".".into()]));
        assert!(rg.contains(&"--fixed-strings".into()) && rg.contains(&"!target".into()));
        let g = grep_args(&o);
        assert!(g.contains(&"-F".into()) && g.contains(&"-i".into()) && g.contains(&"--include=*.rs".into()));
        assert!(g.ends_with(&["-e".into(), "-foo".into(), "--".into(), ".".into()]));
        let re = matcher(&o).unwrap();
        assert_eq!(highlight_ranges(&re, true, "a -FOO b -foox", &|| false), vec![(2, 6)]);
        assert_eq!(split_globs(vec!["*.rs, *.ts".into(), "".into()]), ["*.rs", "*.ts"]);
    }

    #[test]
    fn names() {
        assert!(check_name("a.txt").is_ok());
        for bad in ["", ".", "..", "a/b", "a\\b", "a\nb"] {
            assert!(check_name(bad).is_err(), "{bad:?}");
        }
        assert!(valid_commit("abcd1234") && !valid_commit("HEAD") && !valid_commit("abc"));
    }

    /// Local git status/diff/log against a scratch repository.
    #[test]
    fn local_git() {
        let ok = std::process::Command::new("git").arg("--version").output().is_ok_and(|o| o.status.success());
        if !ok {
            return;
        }
        let dir = std::env::temp_dir().join(format!("sshy-git-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let sh = |args: &[&str]| {
            let st = std::process::Command::new("git").args(["-c", "user.name=t", "-c", "user.email=t@t"]).args(args).current_dir(&dir).output().unwrap();
            assert!(st.status.success(), "{:?}", String::from_utf8_lossy(&st.stderr));
        };
        sh(&["init", "-q"]);
        std::fs::write(dir.join("sub/a.txt"), "one\n").unwrap();
        sh(&["add", "."]);
        let first = dir.join("sub/a.txt");
        assert_eq!(file_diff(&Fs::Local, &first.to_string_lossy(), None, None, None).unwrap().status, "added");
        assert!(file_log(&Fs::Local, &first.to_string_lossy()).unwrap().is_empty());
        sh(&["commit", "-qm", "first"]);
        std::fs::write(dir.join("sub/a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("new.txt"), "n\n").unwrap();

        let fs = Fs::Local;
        let d = dir.to_string_lossy().to_string();
        let (root, prefix) = git_root(&fs, &fs.join(&d, "sub")).unwrap().unwrap();
        assert_eq!(prefix, "sub/");
        assert_eq!(std::fs::canonicalize(&root).unwrap(), std::fs::canonicalize(&dir).unwrap());
        let diff = |name: &str| file_diff(&fs, &fs.join(&d, name), None, None, None);
        let changed = diff("sub/a.txt").unwrap();
        assert_eq!((changed.old.as_str(), changed.new.as_str()), ("one\n", "one\ntwo\n"));
        assert_eq!(diff("new.txt").unwrap().status, "untracked");
        assert!(diff("nope").is_err());
        assert!(blob(&fs, &d, &"f".repeat(40)).is_err());
        let found = ls_files(&fs, &d);
        assert!(found.contains(&"sub/a.txt".to_string()) && found.contains(&"new.txt".to_string()));

        sh(&["add", "new.txt"]);
        assert_eq!(diff("new.txt").unwrap().status, "added");
        let new_path = fs.join(&d, "new.txt");
        std::fs::write(&new_path, "n\nmore\nlines\n").unwrap();
        let (_, mut changes) = parse::parse_status("AM new.txt\0");
        split_git_changes(&fs, &root, &mut changes).unwrap();
        assert_eq!((changes[0].status, changes[0].added), ('A', Some(1)));
        assert_eq!((changes[1].status, changes[1].added), ('M', Some(2)));
        let staged = file_diff(&fs, &new_path, None, None, Some(true)).unwrap();
        let working = file_diff(&fs, &new_path, None, None, Some(false)).unwrap();
        assert_eq!((staged.old.as_str(), staged.new.as_str()), ("", "n\n"));
        assert_eq!((working.old.as_str(), working.new.as_str()), ("n\n", "n\nmore\nlines\n"));
        sh(&["mv", "sub/a.txt", "renamed file.txt"]);
        std::fs::remove_dir(dir.join("sub")).unwrap();
        assert_eq!(file_log(&fs, &fs.join(&d, "sub/a.txt")).unwrap().len(), 1);
        let deleted = diff("sub/a.txt").unwrap();
        assert_eq!((deleted.status, deleted.old.as_str()), ("deleted", "one\n"));
        let renamed = diff("renamed file.txt").unwrap();
        assert_eq!((renamed.old.as_str(), renamed.new.as_str()), ("one\n", "one\ntwo\n"));
        sh(&["commit", "-qm", "move"]);
        let commits = file_log(&fs, &fs.join(&d, "renamed file.txt")).unwrap();
        assert_eq!(commits.len(), 2);
        let history = |c: &Commit| file_diff(&fs, &fs.join(&d, "renamed file.txt"), Some(&c.hash), c.path.as_deref(), None).unwrap();
        let moved = history(&commits[0]);
        assert_eq!((moved.old.as_str(), moved.new.as_str()), ("one\n", "one\n"));
        assert_eq!(history(&commits[1]).status, "added");
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ls_files(fs: &Fs, root: &str) -> Vec<String> {
        let out = fs.exec(root, &git(&["ls-files", "--cached", "--others", "--exclude-standard", "-z"]), FIND_TIMEOUT, MAX_OUTPUT, &|| false).unwrap();
        find_result(out).unwrap().paths
    }
}
