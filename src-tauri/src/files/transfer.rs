//! Plan the entire tree before making changes. Only individual files are
//! transactional: cancellation leaves already published files in place.
use super::{
    check_name, AtomicBool, AtomicU64, Arc, Duration, Files, Fs, Meta, Mutex, Ordering, PathBuf,
    Read, TransferEvent, Write, LOCAL, MAX_OPEN_BYTES, MAX_TRANSFER_FILES, R,
};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::io;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(super) struct Registration {
    files: Files,
    id: String,
    pub cancel: Arc<AtomicBool>,
}

impl Registration {
    pub fn new(files: &Files, id: String) -> R<Self> {
        let mut active = files.transfers.lock().unwrap();
        if active.contains_key(&id) {
            return Err("transfer id already in use".into());
        }
        let cancel = Arc::new(AtomicBool::new(false));
        active.insert(id.clone(), cancel.clone());
        Ok(Self { files: files.clone(), id, cancel })
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.files.transfers.lock().unwrap().remove(&self.id);
    }
}

// Reserve whole destination subtrees, not merely their eventual leaf files.
// Use a conservative case-insensitive key: even Unix mounts can fold case.
static RESERVED: Mutex<BTreeSet<(String, PathBuf)>> = Mutex::new(BTreeSet::new());

struct Reservation {
    root: String,
    keys: BTreeSet<(String, PathBuf)>,
}

fn overlaps(paths: &BTreeSet<(String, PathBuf)>, key: &(String, PathBuf)) -> bool {
    key.1.ancestors().any(|p| paths.contains(&(key.0.clone(), p.to_owned())))
        || paths.range(key..).next().is_some_and(|(h, p)| h == &key.0 && p.starts_with(&key.1))
}

fn canonical(path: &str) -> R<String> {
    std::fs::canonicalize(path).map_err(|e| format!("{path}: {e}"))?
        .into_os_string().into_string().map_err(|_| format!("non-UTF-8 path: {path}"))
}

impl Reservation {
    fn acquire(t: &Transfer<'_>, dir: &str, names: &[String], local_sources: &[String]) -> R<Self> {
        t.check()?;
        let (host, root) = match t.dst {
            Fs::Local => (LOCAL, canonical(dir)?),
            Fs::Remote(r) => (r.host.as_str(), r.with_sftp(|s| s.realpath(dir))?),
        };
        let mut keys = BTreeSet::new();
        for name in names {
            t.check()?;
            let path = t.dst.join(&root, name);
            // Resolve existing macOS entries to the volume's spelling so
            // decomposed and composed names cannot reserve the same file twice.
            #[cfg(target_os = "macos")]
            let path = if t.dst.is_local() && std::path::Path::new(&path).is_file() {
                canonical(&path)?
            } else { path };
            if !keys.insert((host.to_owned(), PathBuf::from(path.to_lowercase()))) {
                return Err(format!("duplicate destination: {name}"));
            }
        }
        for src in local_sources {
            t.check()?;
            if overlaps(&keys, &(host.to_owned(), PathBuf::from(canonical(src)?.to_lowercase()))) {
                return Err(format!("source and destination overlap: {src}"));
            }
        }
        let mut reserved = RESERVED.lock().unwrap();
        if let Some((_, path)) = keys.iter().find(|k| overlaps(&reserved, k)) {
            return Err(format!("destination already in use: {}", path.display()));
        }
        reserved.extend(keys.iter().cloned());
        Ok(Self { root, keys })
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut reserved = RESERVED.lock().unwrap();
        for key in &self.keys {
            reserved.remove(key);
        }
    }
}

pub(super) struct Transfer<'a> {
    pub src: &'a Fs,
    pub dst: &'a Fs,
    pub cancel: &'a AtomicBool,
}

struct Job {
    src: String,
    dst: String,
    meta: Meta,
    replace: bool,
}

fn unique_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    format!("{now:x}-{:x}", NEXT.fetch_add(1, Ordering::Relaxed))
}

fn check_collision<'a>(seen: &mut HashMap<String, &'a str>, name: &str, src: &'a str) -> R<()> {
    check_name(name)?;
    if let Some(other) = seen.insert(name.to_lowercase(), src) {
        return Err(format!("destination conflict for {name}: {other} and {src}"));
    }
    Ok(())
}

// Inspect destination entries without following links. In particular, merging
// into a directory symlink could overwrite files outside the approved tree.
fn targets(dst: &Fs, jobs: &[Job]) -> R<Vec<Option<Meta>>> {
    match dst {
        Fs::Local => jobs.iter().map(|job| match std::fs::symlink_metadata(&job.dst) {
            Ok(m) => Ok(Some(Meta {
                dir: m.is_dir(), regular: m.is_file(),
                #[cfg(unix)]
                mode: Some(std::os::unix::fs::MetadataExt::mode(&m) & 0o777),
                ..Meta::default()
            })),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(format!("{}: {e}", job.dst)),
        }).collect(),
        Fs::Remote(r) => {
            let paths: Vec<_> = jobs.iter().map(|j| j.dst.clone()).collect();
            r.with_sftp(|s| s.lstat_many(&paths).into_iter().map(|res| match res {
                Ok(a) => Ok(Some(Meta { dir: a.is_dir(), regular: a.is_regular(), mode: a.perm, ..Meta::default() })),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e),
            }).collect())
        }
    }
}

impl Transfer<'_> {
    fn check(&self) -> R<()> {
        if self.cancel.load(Ordering::SeqCst) { Err("cancelled".into()) } else { Ok(()) }
    }

    fn inspect(&self, jobs: &mut [Job], approved: Option<&HashSet<String>>) -> R<()> {
        for batch in jobs.chunks_mut(64) {
            self.check()?;
            let existing = targets(self.dst, batch)?;
            for (job, target) in batch.iter_mut().zip(existing) {
                let Some(m) = target else { continue };
                if approved.is_some_and(|set| !set.contains(&self.dst.file_name(&job.dst))) {
                    return Err(format!("{} already exists; replacement not approved", job.dst));
                }
                if job.meta.dir != m.dir || (!m.dir && !m.regular) {
                    return Err(format!("incompatible destination or symlink: {}", job.dst));
                }
                job.replace = true;
                // Replacements retain destination permissions, new files use
                // the source's rwx bits. Never propagate setuid/setgid bits.
                job.meta.mode = m.mode.map(|mode| mode & 0o777);
            }
        }
        Ok(())
    }

    pub fn run(
        &self,
        sources: Vec<String>,
        dir: &str,
        rename: Option<String>,
        approved: Vec<String>,
        emit: &dyn Fn(TransferEvent),
    ) -> R<()> {
        self.check()?;
        if sources.len() > MAX_TRANSFER_FILES {
            return Err(format!("more than {MAX_TRANSFER_FILES} files or folders"));
        }
        if sources.is_empty() || (rename.is_some() && sources.len() != 1) {
            return Err("invalid transfer selection".into());
        }
        emit(TransferEvent::Progress { done: 0, total: 0, files: 0, file: "Planning…".into() });
        let mut seen = HashMap::new();
        let mut names = Vec::new();
        for src in &sources {
            self.check()?;
            let name = rename.clone().unwrap_or_else(|| self.src.file_name(src));
            check_collision(&mut seen, &name, src)?;
            names.push(name);
        }
        let local_copy = self.src.is_local() && self.dst.is_local();
        let reservation = Reservation::acquire(self, dir, &names, if local_copy { &sources } else { &[] })?;
        let mut plan = Vec::new();
        for batch in sources.chunks(64) {
            self.check()?;
            let entries = if self.src.is_local() {
                batch.iter().map(|p| self.src.stat(p).map(|m| Some((p.clone(), m)))).collect::<R<Vec<_>>>()?
            } else {
                self.src.stat_many(batch)?
            };
            for (path, entry) in batch.iter().zip(entries) {
                let (src, meta) = entry.ok_or_else(|| format!("cannot stat {path}"))?;
                let dst = self.dst.join(&reservation.root, &names[plan.len()]);
                plan.push(Job { src, dst, meta, replace: false });
            }
        }
        self.inspect(&mut plan, Some(&approved.into_iter().collect()))?;
        let total = self.expand(&mut plan, emit)?;
        #[cfg(unix)]
        if self.dst.is_local() && plan.iter().any(|j| j.replace) {
            self.check_aliases(&plan)?;
        }
        self.execute(&plan, total, emit)
    }

    fn expand(&self, plan: &mut Vec<Job>, emit: &dyn Fn(TransferEvent)) -> R<u64> {
        let mut last = Instant::now();
        // Breadth first: directory creation will be parent-first, and deep
        // trees don't consume the call stack. Count even skipped linked dirs.
        let mut remaining = MAX_TRANSFER_FILES - plan.len();
        let mut total = Some(0u64);
        let mut i = 0;
        while i < plan.len() {
            self.check()?;
            let job = &plan[i];
            i += 1;
            if last.elapsed() > Duration::from_millis(150) {
                last = Instant::now();
                emit(TransferEvent::Progress { done: 0, total: 0, files: 0, file: format!("Planning… {i}") });
            }
            if !job.meta.dir {
                if !job.meta.regular { return Err(format!("not a regular file: {}", job.src)); }
                total = total.zip(job.meta.size_known.then_some(job.meta.size)).and_then(|(t, n)| t.checked_add(n));
                continue;
            }
            self.check()?;
            let (entries, truncated) = self.src.list_strict(&job.src, remaining, self.cancel)?;
            self.check()?;
            if truncated {
                return Err(format!("more than {MAX_TRANSFER_FILES} files or folders"));
            }
            remaining -= entries.len();
            let (src, dst, merge) = (job.src.clone(), job.dst.clone(), job.replace);
            let start = plan.len();
            let mut seen = HashMap::new();
            for (name, meta) in &entries {
                self.check()?;
                if meta.symlink && meta.dir { continue; }
                check_collision(&mut seen, name, name)?;
                plan.push(Job { src: self.src.join(&src, name), dst: self.dst.join(&dst, name), meta: meta.clone(), replace: false });
            }
            if merge { self.inspect(&mut plan[start..], None)?; }
        }
        Ok(total.unwrap_or(0))
    }

    #[cfg(unix)]
    fn check_aliases(&self, plan: &[Job]) -> R<()> {
        use std::os::unix::fs::MetadataExt;
        let identity = |path: &str| std::fs::metadata(path).map(|m| (m.dev(), m.ino())).map_err(|e| e.to_string());
        let mut originals = HashSet::new();
        if self.src.is_local() {
            for job in plan {
                self.check()?;
                originals.insert(identity(&job.src)?);
            }
        }
        // The filesystem may resolve differently spelled names to the same
        // inode (e.g. composed/decomposed Unicode on macOS). Check before writing.
        let mut destinations = HashSet::new();
        for job in plan.iter().filter(|j| j.replace) {
            self.check()?;
            let id = identity(&job.dst)?;
            if !destinations.insert(id) {
                return Err(format!("duplicate destination: {}", job.dst));
            }
            if originals.contains(&id) {
                return Err(format!("destination aliases a source file: {}", job.dst));
            }
        }
        Ok(())
    }

    fn execute(&self, plan: &[Job], total: u64, emit: &dyn Fn(TransferEvent)) -> R<()> {
        for job in plan.iter().filter(|j| j.meta.dir && !j.replace) {
            self.check()?;
            #[cfg(unix)]
            if self.dst.is_local() {
                use std::os::unix::fs::DirBuilderExt;
                // Keep owner access while populating even a read-only source tree.
                let mode = (job.meta.mode.unwrap_or(0) & 0o077) | 0o700;
                std::fs::DirBuilder::new().mode(mode).create(&job.dst).map_err(|e| e.to_string())?;
                continue;
            }
            self.dst.mkdir(&job.dst)?;
        }
        let mut last = Instant::now();
        let (mut done, mut files) = (0u64, 0);
        for job in plan.iter().filter(|j| !j.meta.dir) {
            self.check()?;
            let file = self.src.file_name(&job.src);
            emit(TransferEvent::Progress { done, total, files, file: file.clone() });
            self.copy_file(job, u64::MAX, &mut |n| {
                done = done.saturating_add(n);
                if last.elapsed() > Duration::from_millis(150) {
                    last = Instant::now();
                    emit(TransferEvent::Progress { done, total, files, file: file.clone() });
                }
            })?;
            files += 1;
        }
        // Once the last file is published, a late cancel can't undo it.
        if files == 0 { self.check()?; }
        emit(TransferEvent::Progress { done, total: done, files, file: String::new() });
        Ok(())
    }

    fn copy_file(&self, job: &Job, limit: u64, progress: &mut dyn FnMut(u64)) -> R<()> {
        self.check()?;
        let size = job.meta.size_known.then_some(job.meta.size);
        let mut rd = self.src.reader_sized(&job.src, size)?;
        let parent = self.dst.parent(&job.dst).ok_or("no destination directory")?;
        let part = self.dst.join(&parent, &format!(".{}.sshy-part", unique_id()));
        self.check()?;
        let mut wr = self.dst.writer_exclusive(&part, job.meta.mode)?;
        // Only clean up after successful exclusive creation, and close the
        // handle first (in particular, Windows may refuse to unlink it).
        let result = (|| {
            let mut buf = vec![0; 256 * 1024];
            let mut copied = 0u64;
            loop {
                self.check()?;
                let len = limit.saturating_sub(copied).saturating_add(1).min(buf.len() as u64) as usize;
                let n = rd.read(&mut buf[..len]).map_err(|e| e.to_string())?;
                if n == 0 { break; }
                self.check()?;
                copied = copied.checked_add(n as u64).ok_or("file too large")?;
                if copied > limit { return Err("file is too large to open locally; download it instead".into()); }
                if size.is_some_and(|s| copied > s) { return Err(format!("source grew: {}", job.src)); }
                wr.write_all(&buf[..n]).map_err(|e| e.to_string())?;
                progress(n as u64);
            }
            if size.is_some_and(|s| copied != s) { return Err(format!("source shrank: {}", job.src)); }
            self.check()?;
            wr.finish().map_err(|e| e.to_string())
        })();
        drop(wr);
        result.and_then(|_| self.check()).and_then(|_| self.dst.publish(&part, &job.dst, job.replace))
            .inspect_err(|_| self.dst.remove_file(&part))
    }
}

/// Each open gets a private directory, even for concurrent opens of the same
/// file. External apps may edit the copy, so don't expire it based on age.
pub(super) fn cache_file(src: &Fs, path: String, mut meta: Meta, cache: PathBuf) -> R<String> {
    if meta.size_known && meta.size > MAX_OPEN_BYTES {
        return Err("file is too large to open locally; download it instead".into());
    }
    let name = src.file_name(&path);
    check_name(&name)?;
    let root = cache.join("open-v2");
    std::fs::create_dir_all(&root).map_err(|e| e.to_string())?;
    let dir = root.join(format!("snapshot-{}", unique_id()));
    let dest = dir.join(name);
    let dst = dest.to_str().ok_or("non-UTF-8 cache path")?.to_string();
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&dir).map_err(|e| e.to_string())?;
    meta.mode = Some(0o600);
    let job = Job { src: path, dst, meta, replace: false };
    let t = Transfer { src, dst: &Fs::Local, cancel: &AtomicBool::new(false) };
    t.copy_file(&job, MAX_OPEN_BYTES, &mut |_| {}).inspect_err(|_| { let _ = std::fs::remove_dir(&dir); })?;
    Ok(job.dst)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    struct Temp(PathBuf);
    impl Temp {
        fn new() -> Self {
            let root = std::env::temp_dir().join(format!("sshy-transfer-{}", unique_id()));
            fs::create_dir(&root).unwrap();
            fs::create_dir(root.join("out")).unwrap();
            Self(root)
        }
        fn path(&self, p: &str) -> String {
            self.0.join(p).into_os_string().into_string().unwrap()
        }
        fn transfer(&self, paths: &[&str], approved: &[&str]) -> R<()> {
            let cancel = AtomicBool::new(false);
            local(&cancel).run(paths.iter().map(|p| self.path(p)).collect(), &self.path("out"), None,
                approved.iter().map(|p| p.to_string()).collect(), &|_| {})
        }
    }
    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn local(cancel: &AtomicBool) -> Transfer<'_> {
        Transfer { src: &Fs::Local, dst: &Fs::Local, cancel }
    }

    #[test]
    fn preflight_checks_names_after_the_first_thousand() {
        let d = Temp::new();
        fs::write(d.path("out/last"), "existing").unwrap();
        let mut names = vec!["missing".to_string(); 1000];
        names.push("last".into());
        assert_eq!(super::super::existing_names(&Fs::Local, &d.path("out"), &names).unwrap(), ["last"]);
    }

    #[test]
    fn approval_covers_only_named_trees_and_progress_counts_written_bytes() {
        let d = Temp::new();
        fs::create_dir(d.path("tree")).unwrap();
        fs::create_dir(d.path("out/tree")).unwrap();
        fs::write(d.path("tree/a"), "new").unwrap();
        fs::write(d.path("out/tree/a"), "old").unwrap();
        fs::write(d.path("out/tree/.a.sshy-part"), "mine").unwrap();
        assert!(d.transfer(&["tree"], &["a"]).unwrap_err().contains("not approved"));
        assert_eq!(fs::read(d.path("out/tree/a")).unwrap(), b"old");
        let done = std::cell::Cell::new(None);
        local(&AtomicBool::new(false)).run(vec![d.path("tree")], &d.path("out"), None, vec!["tree".into()], &|event| {
            if let TransferEvent::Progress { done: n, total, files, .. } = event { done.set(Some((n, total, files))); }
        }).unwrap();
        assert_eq!(done.get(), Some((3, 3, 1)));
        assert_eq!(fs::read(d.path("out/tree/a")).unwrap(), b"new");
        assert_eq!(fs::read(d.path("out/tree/.a.sshy-part")).unwrap(), b"mine");
    }

    #[test]
    fn rejects_conflicts_overlap_and_oversized_selections_before_writing() {
        let d = Temp::new();
        fs::create_dir(d.path("a")).unwrap();
        fs::create_dir(d.path("b")).unwrap();
        fs::write(d.path("a/data"), "a").unwrap();
        fs::write(d.path("b/DATA"), "b").unwrap();
        assert!(d.transfer(&["a/data", "b/DATA"], &[]).unwrap_err().contains("conflict"));
        assert!(d.transfer(&["a/data", "a/data"], &[]).unwrap_err().contains("conflict"));
        assert!(d.transfer(&["out"], &[]).unwrap_err().contains("overlap"));
        assert!(d.transfer(&["."], &[]).is_err());
        assert!(d.transfer(&vec!["a"; MAX_TRANSFER_FILES + 1], &[]).unwrap_err().contains("more than"));
        assert_eq!(fs::read_dir(d.path("out")).unwrap().count(), 0);
        fs::write(d.path("out/file"), "x").unwrap();
        assert!(d.transfer(&["out/file"], &["file"]).unwrap_err().contains("overlap"));
    }

    #[test]
    fn registrations_and_tree_reservations_release_on_drop() {
        let f = Files::default();
        let reg = Registration::new(&f, "test".into()).unwrap();
        assert!(Registration::new(&f, "test".into()).is_err());
        assert!(Arc::ptr_eq(&reg.cancel, &f.transfers.lock().unwrap()["test"]));
        drop(reg);
        assert!(f.transfers.lock().unwrap().is_empty());
        let d = Temp::new();
        let cancel = AtomicBool::new(false);
        let t = local(&cancel);
        let root = || Reservation::acquire(&t, &d.path(""), &["out".into()], &[]);
        let child = || Reservation::acquire(&t, &d.path("out"), &["x".into()], &[]);
        let busy = root().unwrap();
        assert!(root().is_err() && child().is_err());
        drop(busy);
        let _busy = child().unwrap();
        assert!(root().is_err());
    }

    #[test]
    fn cancel_planning_and_partial_copy_and_refuse_late_conflict() {
        let d = Temp::new();
        let cancel = AtomicBool::new(false);
        let t = local(&cancel);
        fs::create_dir(d.path("empty")).unwrap();
        let err = t.run(vec![d.path("empty")], &d.path("out"), None, vec![], &|_| cancel.store(true, Ordering::SeqCst));
        assert_eq!(err.unwrap_err(), "cancelled");
        assert!(!d.0.join("out/empty").exists());
        let src = d.path("src");
        fs::write(&src, "data").unwrap();
        let job = Job { meta: Fs::Local.stat(&src).unwrap(), src, dst: d.path("out/target"), replace: false };
        cancel.store(false, Ordering::SeqCst);
        let err = t.copy_file(&job, u64::MAX, &mut |_| cancel.store(true, Ordering::SeqCst));
        assert_eq!(err.unwrap_err(), "cancelled");
        assert_eq!(fs::read_dir(d.path("out")).unwrap().count(), 0);
        cancel.store(false, Ordering::SeqCst);
        assert!(t.copy_file(&job, u64::MAX, &mut |_| fs::write(&job.dst, "late").unwrap()).is_err());
        assert_eq!(fs::read(&job.dst).unwrap(), b"late");
        assert_eq!(fs::read_dir(d.path("out")).unwrap().count(), 1);
    }

    #[test]
    fn changing_size_and_unknown_size_stream_limit_preserve_destination() {
        let d = Temp::new();
        let src = d.path("src");
        fs::write(&src, vec![1; 512 * 1024]).unwrap();
        let mut job = Job { meta: Fs::Local.stat(&src).unwrap(), src, dst: d.path("out/target"), replace: true };
        fs::write(&job.dst, "old").unwrap();
        let cancel = AtomicBool::new(false);
        let t = local(&cancel);
        let result = t.copy_file(&job, u64::MAX, &mut |_| fs::write(&job.src, "short").unwrap());
        assert!(result.unwrap_err().contains("shrank"));
        job.meta = Fs::Local.stat(&job.src).unwrap();
        fs::write(&job.src, "longer").unwrap();
        assert!(t.copy_file(&job, u64::MAX, &mut |_| {}).is_err());
        job.meta.size_known = false;
        assert!(t.copy_file(&job, 5, &mut |_| {}).unwrap_err().contains("too large"));
        assert_eq!(fs::read(&job.dst).unwrap(), b"old");
        assert_eq!(fs::read_dir(d.path("out")).unwrap().count(), 1);
        t.copy_file(&job, 6, &mut |_| {}).unwrap();
        assert_eq!(fs::read(&job.dst).unwrap(), b"longer");
    }

    #[cfg(unix)]
    #[test]
    fn preserves_file_permissions_and_rejects_hard_links_and_redirected_trees() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let d = Temp::new();
        fs::write(d.path("exec"), "new").unwrap();
        fs::set_permissions(d.path("exec"), fs::Permissions::from_mode(0o700)).unwrap();
        d.transfer(&["exec"], &[]).unwrap();
        let mode = || fs::metadata(d.path("out/exec")).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(), 0o700);
        fs::set_permissions(d.path("out/exec"), fs::Permissions::from_mode(0o600)).unwrap();
        d.transfer(&["exec"], &["exec"]).unwrap();
        assert_eq!(mode(), 0o600);
        fs::hard_link(d.path("exec"), d.path("out/alias")).unwrap();
        assert!(local(&AtomicBool::new(false)).run(vec![d.path("exec")], &d.path("out"), Some("alias".into()),
            vec!["alias".into()], &|_| {}).unwrap_err().contains("aliases"));
        fs::write(d.path("other"), "x").unwrap();
        fs::hard_link(d.path("out/exec"), d.path("out/other")).unwrap();
        assert!(d.transfer(&["exec", "other"], &["exec", "other"]).unwrap_err().contains("duplicate destination"));
        fs::create_dir(d.path("tree")).unwrap();
        symlink(&d.0, d.path("out/tree")).unwrap();
        assert!(d.transfer(&["tree"], &["tree"]).unwrap_err().contains("symlink"));
    }

    #[cfg(unix)]
    #[test]
    fn strict_planning_rejects_special_files_and_invalid_names() {
        use std::os::unix::{ffi::OsStringExt, fs::symlink};
        let d = Temp::new();
        fs::create_dir(d.path("folder")).unwrap();
        symlink("/dev/null", d.path("folder/device")).unwrap();
        assert!(super::super::regular_file(&Fs::Local, &d.path("folder/device")).is_err());
        assert!(d.transfer(&["folder"], &[]).unwrap_err().contains("regular"));
        fs::write(d.0.join("folder").join(std::ffi::OsString::from_vec(vec![0xff])), "x").unwrap();
        assert!(d.transfer(&["folder"], &[]).unwrap_err().contains("UTF-8"));
        assert!(!d.0.join("out/folder").exists());
    }

    #[cfg(unix)]
    #[test]
    fn new_tree_keeps_private_access_and_skips_linked_folders() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let d = Temp::new();
        fs::create_dir_all(d.path("tree/sub")).unwrap();
        fs::set_permissions(d.path("tree"), fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(d.path("tree/sub/data"), "content").unwrap();
        symlink("..", d.path("tree/sub/loop")).unwrap();
        d.transfer(&["tree"], &[]).unwrap();
        assert_eq!(fs::metadata(d.path("out/tree")).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(fs::read(d.path("out/tree/sub/data")).unwrap(), b"content");
        assert!(!d.0.join("out/tree/sub/loop").exists());
    }

    #[test]
    fn snapshots_are_distinct_and_failure_leaves_no_partial_file() {
        let d = Temp::new();
        let src = d.path("report.csv");
        fs::write(&src, "a").unwrap();
        let m = Fs::Local.stat(&src).unwrap();
        let open = || cache_file(&Fs::Local, src.clone(), m.clone(), d.0.clone());
        let first = open().unwrap();
        // An external editor can change the file without touching the directory mtime.
        #[cfg(unix)]
        fs::File::open(std::path::Path::new(&first).parent().unwrap()).unwrap().set_modified(UNIX_EPOCH).unwrap();
        fs::write(&first, "local edit").unwrap();
        fs::write(&src, "b").unwrap();
        let second = open().unwrap();
        assert_eq!(fs::read(first).unwrap(), b"local edit");
        assert_eq!(fs::read(second).unwrap(), b"b");
        fs::write(&src, "grew").unwrap();
        assert!(open().is_err());
        assert_eq!(fs::read_dir(d.path("open-v2")).unwrap().count(), 2);
    }

    #[test]
    fn tail_keeps_complete_first_line_and_drops_fragments() {
        use super::super::tail_window;
        assert_eq!(tail_window(b"\nfirst\nlast\n"), b"first\nlast\n");
        assert_eq!(tail_window(b"partial\nlast\n"), b"last\n");
        assert_eq!(tail_window(b"\xc3\xa9part\nlast"), b"last");
    }
}
