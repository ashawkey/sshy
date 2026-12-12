//! File browser backend: listing, previews, transfers, search and git for
//! this computer and ssh hosts. Everything is on demand: nothing connects
//! until the file panel asks, and idle remote sessions are closed.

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
        let hosts = f.hosts.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_secs(15));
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
    let paths: Vec<String> = paths.into_iter().take(64).collect();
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
    blocking(&files, &host, move |fs| {
        let mut out = Vec::new();
        for n in names.into_iter().take(1000) {
            if fs.exists(&fs.join(&dir, &n))? {
                out.push(n);
            }
        }
        Ok(out)
    })
    .await
}

fn check_name(name: &str) -> R<()> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) || name.chars().any(char::is_control) {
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

#[tauri::command]
pub async fn files_read(files: tauri::State<'_, Files>, host: String, path: String, tail: Option<bool>) -> R<Preview> {
    let want_tail = tail.unwrap_or(false);
    blocking(&files, &host, move |fs| {
        let m = fs.stat(&path)?;
        if m.dir {
            return Err("is a directory".into());
        }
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
        if want_tail && m.size > MAX_TEXT_BYTES as u64 {
            let data = fs.read_tail(&path, m.size, MAX_TEXT_BYTES)?;
            let slice = trim_tail_start(&data);
            if is_binary(slice) {
                return Ok(p);
            }
            p.truncated = true;
            p.tail = true;
            p.kind = "text";
            p.text = Some(String::from_utf8_lossy(slice).into_owned());
            return Ok(p);
        }
        let data = fs.read_head(&path, MAX_TEXT_BYTES + 1)?;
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
        let m = fs.stat(&path)?;
        if m.size > max {
            return Err(format!("file is larger than {} MB", max / (1024 * 1024)));
        }
        let data = fs.read_head(&path, max as usize + 1)?;
        if data.len() as u64 > max {
            return Err(format!("file is larger than {} MB", max / (1024 * 1024)));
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
        if fs.is_local() {
            return Ok(path);
        }
        let m = fs.stat(&path)?;
        if m.dir {
            return Err("is a directory".into());
        }
        if m.size > MAX_OPEN_BYTES {
            return Err("file is too large to open locally; download it instead".into());
        }
        let cache = cache.ok_or("no cache directory")?;
        let host = match &fs {
            Fs::Remote(r) => r.host.clone(),
            Fs::Local => unreachable!(),
        };
        // Keep the remote layout so different files with one name don't clash.
        let safe = |s: &str| s.chars().map(|c| if c.is_alphanumeric() || "-_.".contains(c) { c } else { '_' }).collect::<String>();
        let dir = cache.join("open").join(safe(&host)).join(safe(fs.parent(&path).as_deref().unwrap_or("")));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let dest = dir.join(fs.file_name(&path));
        let mut rd = fs.reader(&path)?;
        let tmp = dest.with_extension("sshy-part");
        let mut out = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
        std::io::copy(&mut rd, &mut out).map_err(|e| e.to_string())?;
        drop(out);
        std::fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
        Ok(dest.to_string_lossy().into_owned())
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

struct Job {
    src: String,
    dst: String,
    size: u64,
}

/// Plan the copy of `src` (file or folder) to `dst`: folders to create, files to copy.
fn plan(src_fs: &Fs, dst_fs: &Fs, src: &str, dst: &str, dirs: &mut Vec<String>, jobs: &mut Vec<Job>) -> R<()> {
    let m = src_fs.stat(src)?;
    if !m.dir {
        jobs.push(Job { src: src.into(), dst: dst.into(), size: m.size });
        return Ok(());
    }
    dirs.push(dst.into());
    let (entries, _) = src_fs.list(src, usize::MAX)?;
    for (name, em) in entries {
        if jobs.len() + dirs.len() > MAX_TRANSFER_FILES {
            return Err(format!("more than {MAX_TRANSFER_FILES} files"));
        }
        // Linked folders could loop; linked files are copied as files.
        if em.symlink && em.dir {
            continue;
        }
        plan(src_fs, dst_fs, &src_fs.join(src, &name), &dst_fs.join(dst, &name), dirs, jobs)?;
    }
    Ok(())
}

fn copy_file(src_fs: &Fs, dst_fs: &Fs, job: &Job, cancel: &AtomicBool, progress: &mut dyn FnMut(u64)) -> R<()> {
    let name = dst_fs.file_name(&job.dst);
    let dir = dst_fs.parent(&job.dst).unwrap_or_default();
    let part = dst_fs.join(&dir, &format!(".{name}.sshy-part"));
    let mut rd = src_fs.reader(&job.src)?;
    let mut wr = dst_fs.writer(&part)?;
    let res = (|| -> R<()> {
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err("cancelled".into());
            }
            let n = rd.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            wr.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            progress(n as u64);
        }
        wr.finish().map_err(|e| e.to_string())
    })();
    drop(wr);
    if let Err(e) = res {
        dst_fs.remove_file(&part);
        return Err(e);
    }
    dst_fs.rename(&part, &job.dst).inspect_err(|_| dst_fs.remove_file(&part))
}

/// Copy `sources` (files or folders on `from`) into the folder `dest_dir`
/// on `to`; `dest_name` renames a single source. Existing files are replaced.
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
    on_event: Channel<TransferEvent>,
) -> R<()> {
    if let Some(n) = &dest_name {
        check_name(n)?;
    }
    let cancel = Arc::new(AtomicBool::new(false));
    files.transfers.lock().unwrap().insert(id.clone(), cancel.clone());
    let src_fs = files.fs(&from)?;
    let dst_fs = files.fs(&to)?;
    // Keeps the remote side's session marked busy.
    let remote = if from == LOCAL { &to } else { &from };
    let ev = on_event.clone();
    let res = blocking(&files, remote, move |_| {
        let (mut dirs, mut jobs) = (Vec::new(), Vec::new());
        for src in &sources {
            let name = match &dest_name {
                Some(n) if sources.len() == 1 => n.clone(),
                _ => src_fs.file_name(src),
            };
            check_name(&name)?;
            plan(&src_fs, &dst_fs, src, &dst_fs.join(&dest_dir, &name), &mut dirs, &mut jobs)?;
        }
        let total: u64 = jobs.iter().map(|j| j.size).sum();
        for d in &dirs {
            if !dst_fs.stat(d).is_ok_and(|m| m.dir) {
                dst_fs.mkdir(d)?;
            }
        }
        let mut done = 0u64;
        let mut last = std::time::Instant::now();
        for (i, job) in jobs.iter().enumerate() {
            let file = src_fs.file_name(&job.src);
            let _ = ev.send(TransferEvent::Progress { done, total, files: i, file: file.clone() });
            copy_file(&src_fs, &dst_fs, job, &cancel, &mut |n| {
                done += n;
                if last.elapsed() > Duration::from_millis(150) {
                    last = std::time::Instant::now();
                    let _ = ev.send(TransferEvent::Progress { done, total, files: i, file: file.clone() });
                }
            })?;
        }
        let _ = ev.send(TransferEvent::Progress { done: total, total, files: jobs.len(), file: String::new() });
        Ok(())
    })
    .await;
    files.transfers.lock().unwrap().remove(&id);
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

fn split_nul(out: &[u8]) -> Vec<String> {
    out.split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).trim_start_matches("./").to_string())
        .collect()
}

const SKIP_DIRS: &[&str] = &[".git", "node_modules", "__pycache__", ".venv", "venv", ".cache", "target", ".mypy_cache", ".tox"];

fn walk_local(root: &std::path::Path, rel: &str, depth: usize, out: &mut Vec<String>) {
    if depth > 12 || out.len() >= MAX_FIND_PATHS {
        return;
    }
    let Ok(rd) = std::fs::read_dir(root.join(rel)) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let p = if rel.is_empty() { name.clone() } else { format!("{rel}/{name}") };
        let Ok(ft) = e.file_type() else { continue };
        if ft.is_dir() {
            if !SKIP_DIRS.contains(&name.as_str()) {
                walk_local(root, &p, depth + 1, out);
            }
        } else {
            out.push(p);
            if out.len() >= MAX_FIND_PATHS {
                return;
            }
        }
    }
}

/// File paths under `root` for fuzzy finding: tracked and untracked files of
/// a git repository, otherwise a walk that skips VCS / dependency folders.
#[tauri::command]
pub async fn files_find(files: tauri::State<'_, Files>, host: String, root: String) -> R<FindResult> {
    blocking(&files, &host, move |fs| {
        let root = fs.expand(&root)?;
        let argv: Vec<String> = ["git", "ls-files", "--cached", "--others", "--exclude-standard", "-z"].map(String::from).to_vec();
        let out = fs.exec(&root, &argv, FIND_TIMEOUT, MAX_OUTPUT, &|| false)?;
        let mut paths = if out.ok() || out.truncated {
            split_nul(&out.stdout)
        } else if fs.is_local() {
            let mut v = Vec::new();
            walk_local(std::path::Path::new(&root), "", 0, &mut v);
            v
        } else {
            let mut argv: Vec<String> = vec!["find".into(), ".".into(), "-maxdepth".into(), "12".into(), "(".into()];
            for (i, d) in SKIP_DIRS.iter().enumerate() {
                if i > 0 {
                    argv.push("-o".into());
                }
                argv.extend(["-name".into(), d.to_string()]);
            }
            argv.extend([")", "-prune", "-o", "-type", "f", "-print0"].map(String::from));
            let out = fs.exec(&root, &argv, FIND_TIMEOUT, MAX_OUTPUT, &|| false)?;
            if out.stdout.is_empty() && !out.ok() {
                return Err(out.error());
            }
            split_nul(&out.stdout)
        };
        let truncated = paths.len() > MAX_FIND_PATHS || out.truncated;
        paths.truncate(MAX_FIND_PATHS);
        Ok(FindResult { paths, truncated })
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
    tool: &'static str,
}

fn rg_args(o: &SearchOpts) -> Vec<String> {
    let mut a: Vec<String> = [
        "rg", "--json", "--no-config", "--no-messages", "--hidden", "--glob", "!.git", "--max-count", "50", "--max-filesize", "1M",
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
    let mut a: Vec<String> = ["grep", "-rIn", "--null", "-m", "50", "--exclude-dir=.git"].map(String::from).to_vec();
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
fn highlight_ranges(re: &regex::Regex, word: bool, text: &str) -> Vec<(usize, usize)> {
    let is_word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric() || c == '_');
    re.find_iter(text)
        .filter(|m| !word || (!is_word(text[..m.start()].chars().next_back()) && !is_word(text[m.end()..].chars().next())))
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

/// Content search under `root` with ripgrep (grep when rg is missing). A new
/// search on the same host stops the previous one.
#[tauri::command]
pub async fn files_search(files: tauri::State<'_, Files>, host: String, root: String, opts: SearchOpts) -> R<SearchResult> {
    let mut opts = opts;
    opts.include = split_globs(opts.include);
    opts.exclude = split_globs(opts.exclude);
    if opts.query.is_empty() || opts.query.len() > 1000 {
        return Err("invalid query".into());
    }
    let gen = files.search_gen.lock().unwrap().entry(host.clone()).or_default().clone();
    let me = gen.fetch_add(1, Ordering::SeqCst) + 1;
    blocking(&files, &host, move |fs| {
        let root = fs.expand(&root)?;
        let cancel = || gen.load(Ordering::SeqCst) != me;
        let mut c = Collector::default();
        let mut tool = "rg";
        let mut out = fs.exec(&root, &rg_args(&opts), SEARCH_TIMEOUT, MAX_OUTPUT, &cancel)?;
        if out.missing() {
            tool = "grep";
            out = fs.exec(&root, &grep_args(&opts), SEARCH_TIMEOUT, MAX_OUTPUT, &cancel)?;
            if out.missing() {
                return Err("searching needs ripgrep (rg) or grep on this host".into());
            }
            let re = matcher(&opts);
            let word = opts.word;
            parse::parse_grep(&out.stdout, &mut c, &|t| re.as_ref().map(|r| highlight_ranges(r, word, t)).unwrap_or_default());
        } else {
            parse::parse_rg(&out.stdout_str(), &mut c);
        }
        // rg/grep exit 1: no match; 2: errors (still with results, e.g. unreadable files).
        if c.total == 0 && out.code == Some(2) && !out.stderr.trim().is_empty() {
            return Err(out.error());
        }
        for f in &mut c.files {
            f.path = fs.join(&root, &f.rel);
        }
        let reason = if out.cancelled {
            Some("cancelled")
        } else if out.timed_out {
            Some("timeout")
        } else if c.limited || out.truncated {
            Some("limit")
        } else {
            None
        };
        Ok(SearchResult { files: c.files, total: c.total, reason, tool })
    })
    .await
}

// ---------------------------------------------------------------------- git

fn git(args: &[&str]) -> Vec<String> {
    std::iter::once("git").chain(args.iter().copied()).map(String::from).collect()
}

/// Repository root containing `dir`, or None outside a repository.
fn git_root(fs: &Fs, dir: &str) -> R<Option<String>> {
    let out = fs.exec(dir, &git(&["rev-parse", "--show-toplevel"]), GIT_TIMEOUT, 64 * 1024, &|| false)?;
    if out.missing() {
        return Err("git is not installed on this host".into());
    }
    if !out.ok() {
        return Ok(None);
    }
    let root = out.stdout_str().trim().to_string();
    // Git for Windows prints C:/x/y.
    Ok(Some(if cfg!(windows) && fs.is_local() { root.replace('/', "\\") } else { root }))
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
        let Some(root) = git_root(&fs, &dir)? else { return Ok(st) };
        let out = fs.exec(
            &root,
            &git(&["--no-optional-locks", "-c", "core.quotepath=off", "status", "--porcelain=v1", "-z", "--branch", "--untracked-files=all"]),
            GIT_STATUS_TIMEOUT,
            MAX_OUTPUT,
            &|| false,
        )?;
        if !out.ok() {
            return Err(out.error());
        }
        let (b, mut changes) = parse::parse_status(&out.stdout_str());
        st.truncated = changes.len() > MAX_CHANGES;
        changes.truncate(MAX_CHANGES);
        let num = fs.exec(&root, &git(&["--no-optional-locks", "diff", "--numstat", "-z", "HEAD"]), GIT_STATUS_TIMEOUT, MAX_OUTPUT, &|| false)?;
        if num.ok() {
            let counts: HashMap<String, (Option<u64>, Option<u64>)> =
                parse::parse_numstat(&num.stdout_str()).into_iter().map(|(p, a, r)| (p, (a, r))).collect();
            for c in &mut changes {
                if let Some(&(a, r)) = counts.get(&c.rel) {
                    c.added = a;
                    c.removed = r;
                }
            }
        }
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

/// `git cat-file blob <spec>` in `dir`; None when the object doesn't exist.
fn blob(fs: &Fs, dir: &str, spec: &str) -> R<Option<Vec<u8>>> {
    let out = fs.exec(dir, &git(&["cat-file", "blob", spec]), GIT_TIMEOUT, MAX_TEXT_BYTES + 1, &|| false)?;
    Ok((out.ok() || out.truncated).then_some(out.stdout))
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
) -> R<GitDiff> {
    blocking(&files, &host, move |fs| {
        let dir = fs.parent(&path).ok_or("invalid path")?;
        let (old, new, status) = if let Some(c) = commit {
            if !valid_commit(&c) {
                return Err("invalid commit".into());
            }
            let root = git_root(&fs, &dir)?.ok_or("not a git repository")?;
            let rp = repo_path.ok_or("missing path")?;
            let old = blob(&fs, &root, &format!("{c}^:{rp}"))?;
            let new = blob(&fs, &root, &format!("{c}:{rp}"))?;
            let status = match (&old, &new) {
                (None, Some(_)) => "added",
                (Some(_), None) => "deleted",
                _ => "modified",
            };
            (old.unwrap_or_default(), new.unwrap_or_default(), status)
        } else {
            git_root(&fs, &dir)?.ok_or("not a git repository")?;
            let name = fs.file_name(&path);
            let old = blob(&fs, &dir, &format!("HEAD:./{name}"))?;
            let new = match fs.stat(&path) {
                Ok(_) => Some(fs.read_head(&path, MAX_TEXT_BYTES + 1)?),
                Err(_) => None,
            };
            let status = match (&old, &new) {
                (None, Some(_)) => "untracked",
                (Some(_), None) => "deleted",
                (Some(o), Some(n)) if o == n => "unchanged",
                _ => "modified",
            };
            (old.unwrap_or_default(), new.unwrap_or_default(), status)
        };
        let too_large = old.len() > MAX_TEXT_BYTES || new.len() > MAX_TEXT_BYTES;
        let binary = is_binary(&old) || is_binary(&new);
        let text = |b: Vec<u8>| if too_large || binary { String::new() } else { String::from_utf8_lossy(&b).into_owned() };
        Ok(GitDiff { status, old: text(old), new: text(new), binary, too_large })
    })
    .await
}

/// History of one file (follows renames).
#[tauri::command]
pub async fn git_log(files: tauri::State<'_, Files>, host: String, path: String) -> R<Vec<Commit>> {
    blocking(&files, &host, move |fs| {
        let dir = fs.parent(&path).ok_or("invalid path")?;
        let name = fs.file_name(&path);
        let n = format!("-n{}", MAX_LOG_COMMITS);
        let out = fs.exec(
            &dir,
            &git(&[
                "-c",
                "core.quotepath=off",
                "--literal-pathspecs",
                "log",
                "--follow",
                &n,
                "--name-only",
                "--format=%x1e%H%x1f%h%x1f%an%x1f%at%x1f%s",
                "--",
                &name,
            ]),
            GIT_TIMEOUT,
            MAX_OUTPUT,
            &|| false,
        )?;
        if out.missing() {
            return Err("git is not installed on this host".into());
        }
        if !out.ok() {
            return Err(out.error());
        }
        Ok(parse::parse_log(&out.stdout_str()))
    })
    .await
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
    fn media_types() {
        assert_eq!(media_type("A.PNG").unwrap().0, "image");
        assert_eq!(media_type("x.mp4").unwrap().1, "video/mp4");
        assert_eq!(media_type("doc.pdf").unwrap().0, "pdf");
        assert!(media_type("main.rs").is_none());
        assert!(media_type("Makefile").is_none());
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
        assert_eq!(highlight_ranges(&re, true, "a -FOO b -foox"), vec![(2, 6)]);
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
        sh(&["commit", "-qm", "first"]);
        std::fs::write(dir.join("sub/a.txt"), "one\ntwo\n").unwrap();
        std::fs::write(dir.join("new.txt"), "n\n").unwrap();

        let fs = Fs::Local;
        let d = dir.to_string_lossy().to_string();
        let root = git_root(&fs, &fs.join(&d, "sub")).unwrap().unwrap();
        assert_eq!(std::fs::canonicalize(&root).unwrap(), std::fs::canonicalize(&dir).unwrap());
        let old = blob(&fs, &fs.join(&d, "sub"), "HEAD:./a.txt").unwrap().unwrap();
        assert_eq!(old, b"one\n");
        assert!(blob(&fs, &d, "HEAD:./nope").unwrap().is_none());
        let found = ls_files(&fs, &d);
        assert!(found.contains(&"sub/a.txt".to_string()) && found.contains(&"new.txt".to_string()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn ls_files(fs: &Fs, root: &str) -> Vec<String> {
        let out = fs.exec(root, &git(&["ls-files", "--cached", "--others", "--exclude-standard", "-z"]), FIND_TIMEOUT, MAX_OUTPUT, &|| false).unwrap();
        split_nul(&out.stdout)
    }
}
