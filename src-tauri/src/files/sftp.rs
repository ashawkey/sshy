//! Minimal SFTP v3 client speaking over a child process's stdin/stdout
//! (`ssh -s <host> sftp`). The SSH transport stays the system `ssh`.
//!
//! Requests are multiplexed by id: a reader thread routes each reply to the
//! channel of the request waiting for it, so reads and writes can be
//! pipelined (many requests in flight) for reasonable throughput.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

const FXP_INIT: u8 = 1;
const FXP_VERSION: u8 = 2;
const FXP_OPEN: u8 = 3;
const FXP_CLOSE: u8 = 4;
const FXP_READ: u8 = 5;
const FXP_WRITE: u8 = 6;
const FXP_LSTAT: u8 = 7;
const FXP_OPENDIR: u8 = 11;
const FXP_READDIR: u8 = 12;
const FXP_REMOVE: u8 = 13;
const FXP_MKDIR: u8 = 14;
const FXP_REALPATH: u8 = 16;
const FXP_STAT: u8 = 17;
const FXP_RENAME: u8 = 18;
const FXP_EXTENDED: u8 = 200;

const FXP_STATUS: u8 = 101;
const FXP_HANDLE: u8 = 102;
const FXP_DATA: u8 = 103;
const FXP_NAME: u8 = 104;
const FXP_ATTRS: u8 = 105;

const FX_OK: u32 = 0;
const FX_EOF: u32 = 1;
const FX_NO_SUCH_FILE: u32 = 2;
const FX_PERMISSION_DENIED: u32 = 3;

pub const OPEN_READ: u32 = 0x01;
pub const OPEN_WRITE: u32 = 0x02;
pub const OPEN_CREATE: u32 = 0x08;
const OPEN_EXCL: u32 = 0x20;

const ATTR_SIZE: u32 = 0x01;
const ATTR_UIDGID: u32 = 0x02;
const ATTR_PERMISSIONS: u32 = 0x04;
const ATTR_ACMODTIME: u32 = 0x08;
const ATTR_EXTENDED: u32 = 0x8000_0000;

/// Bytes per read/write request (every server must accept 32 KiB).
const CHUNK: usize = 32 * 1024;
/// Requests kept in flight while streaming a file.
const DEPTH: usize = 32;
const MAX_PENDING: usize = 8 * DEPTH;
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
const CANCEL_POLL: Duration = Duration::from_millis(50);

pub(super) fn check_cancel(cancel: Option<&AtomicBool>) -> io::Result<()> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        return Err(io::Error::new(io::ErrorKind::Interrupted, "cancelled"));
    }
    Ok(())
}

fn wait_time(deadline: Instant, cancel: Option<&AtomicBool>) -> Duration {
    let left = deadline.saturating_duration_since(Instant::now());
    if cancel.is_some() { left.min(CANCEL_POLL) } else { left }
}

#[derive(Debug, Clone, Default)]
pub struct Attrs {
    pub size: Option<u64>,
    pub perm: Option<u32>,
    pub mtime: Option<u32>,
}

impl Attrs {
    fn file_type(&self) -> u32 {
        self.perm.unwrap_or(0) & 0o170000
    }
    pub fn is_dir(&self) -> bool {
        self.file_type() == 0o040000
    }
    pub fn has_type(&self) -> bool {
        self.file_type() != 0
    }
    pub fn is_regular(&self) -> bool {
        self.file_type() == 0o100000
    }
    pub fn is_link(&self) -> bool {
        self.file_type() == 0o120000
    }
}

struct Reply {
    kind: u8,
    body: Vec<u8>,
}

struct Transport {
    alive: AtomicBool,
    pending: Mutex<HashMap<u32, mpsc::Sender<Reply>>>,
    slot: Condvar,
    terminate: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Transport {
    fn shutdown(&self) {
        if self.alive.swap(false, Ordering::SeqCst) {
            // Dropping the senders wakes every waiting request with an error.
            self.pending.lock().unwrap().clear();
            self.slot.notify_all();
            if let Some(terminate) = self.terminate.lock().unwrap().take() {
                terminate();
            }
        }
    }
}

struct Request {
    rx: mpsc::Receiver<Reply>,
    deadline: Instant,
}

pub struct Sftp {
    out: mpsc::SyncSender<Vec<u8>>,
    transport: Arc<Transport>,
    home: OnceLock<String>,
    next: AtomicU32,
    posix_rename: bool,
}

// ------------------------------------------------------------ encoding

fn put_u32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn put_u64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_be_bytes());
}
fn put_str(b: &mut Vec<u8>, s: &[u8]) {
    put_u32(b, s.len() as u32);
    b.extend_from_slice(s);
}

struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

fn bad() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "malformed sftp reply")
}

impl<'a> Rd<'a> {
    fn new(b: &'a [u8]) -> Self {
        Rd { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> io::Result<&'a [u8]> {
        let end = self.p.checked_add(n).filter(|&e| e <= self.b.len()).ok_or_else(bad)?;
        let s = &self.b[self.p..end];
        self.p = end;
        Ok(s)
    }
    fn u32(&mut self) -> io::Result<u32> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> io::Result<u64> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn bytes(&mut self) -> io::Result<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    fn string(&mut self) -> io::Result<String> {
        Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
    }
    fn attrs(&mut self) -> io::Result<Attrs> {
        let flags = self.u32()?;
        let mut a = Attrs::default();
        if flags & ATTR_SIZE != 0 {
            a.size = Some(self.u64()?);
        }
        if flags & ATTR_UIDGID != 0 {
            self.take(8)?;
        }
        if flags & ATTR_PERMISSIONS != 0 {
            a.perm = Some(self.u32()?);
        }
        if flags & ATTR_ACMODTIME != 0 {
            self.u32()?;
            a.mtime = Some(self.u32()?);
        }
        if flags & ATTR_EXTENDED != 0 {
            for _ in 0..self.u32()? {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(a)
    }
}

fn read_packet(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_be_bytes(len) as usize;
    if len == 0 || len > 1 << 24 {
        return Err(bad());
    }
    let mut body = vec![0u8; len];
    r.read_exact(&mut body)?;
    let kind = body[0];
    body.remove(0);
    Ok((kind, body))
}

fn status_error(body: &[u8]) -> io::Error {
    let mut r = Rd::new(body);
    let code = r.u32().unwrap_or(4);
    let msg = r.string().unwrap_or_default();
    let kind = match code {
        FX_NO_SUCH_FILE => io::ErrorKind::NotFound,
        FX_PERMISSION_DENIED => io::ErrorKind::PermissionDenied,
        _ => io::ErrorKind::Other,
    };
    let msg = if msg.is_empty() {
        match code {
            FX_NO_SUCH_FILE => "no such file".into(),
            FX_PERMISSION_DENIED => "permission denied".into(),
            8 => "operation unsupported".into(),
            _ => "failure".into(),
        }
    } else {
        msg
    };
    io::Error::new(kind, msg)
}

fn status_code(body: &[u8]) -> u32 {
    Rd::new(body).u32().unwrap_or(4)
}

fn closed() -> io::Error {
    io::Error::new(io::ErrorKind::BrokenPipe, "sftp connection closed")
}

impl Sftp {
    /// Handshake over `input` (the server's output) and `output` (its input),
    /// then start the reply router. Fails on timeout or if the peer exits.
    pub fn start(
        mut input: impl Read + Send + 'static,
        mut output: impl Write + Send + 'static,
        cancel: &dyn Fn() -> bool,
        terminate: impl FnOnce() + Send + 'static,
    ) -> io::Result<Sftp> {
        let mut init = Vec::new();
        put_u32(&mut init, 5);
        init.push(FXP_INIT);
        put_u32(&mut init, 3);
        let (out, packets) = mpsc::sync_channel::<Vec<u8>>(MAX_PENDING);
        let transport = Arc::new(Transport {
            alive: AtomicBool::new(true),
            pending: Mutex::new(HashMap::new()),
            slot: Condvar::new(),
            terminate: Mutex::new(Some(Box::new(terminate))),
        });
        let (hs_tx, hs_rx) = mpsc::channel::<io::Result<bool>>();
        // Only this thread touches the pipe. Even INIT and a full pipe are
        // covered by the caller's deadline; termination releases the writer.
        {
            let transport = transport.clone();
            let hs_tx = hs_tx.clone();
            std::thread::spawn(move || {
                for pkt in std::iter::once(init).chain(packets) {
                    if !transport.alive.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Err(e) = output.write_all(&pkt).and_then(|_| output.flush()) {
                        transport.shutdown();
                        let _ = hs_tx.send(Err(e));
                        break;
                    }
                }
            });
        }
        {
            let transport = transport.clone();
            std::thread::spawn(move || {
                let version = read_packet(&mut input).and_then(|(kind, body)| {
                    if kind != FXP_VERSION {
                        return Err(bad());
                    }
                    let mut r = Rd::new(&body);
                    if r.u32()? != 3 {
                        return Err(bad());
                    }
                    let mut posix_rename = false;
                    while r.p < body.len() {
                        let (name, version) = (r.bytes()?, r.bytes()?);
                        posix_rename |= name == b"posix-rename@openssh.com" && version == b"1";
                    }
                    Ok(posix_rename)
                });
                let ok = version.is_ok();
                let _ = hs_tx.send(version);
                if ok {
                    while let Ok((kind, body)) = read_packet(&mut input) {
                        if body.len() < 4 {
                            break;
                        }
                        let id = u32::from_be_bytes(body[..4].try_into().unwrap());
                        let tx = transport.pending.lock().unwrap().remove(&id);
                        if let Some(tx) = tx {
                            transport.slot.notify_all();
                            let _ = tx.send(Reply { kind, body: body[4..].to_vec() });
                        }
                    }
                }
                transport.shutdown();
            });
        }
        let mut s = Sftp {
            out,
            transport,
            home: OnceLock::new(),
            next: AtomicU32::new(1),
            posix_rename: false,
        };
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        loop {
            if cancel() {
                return Err(closed());
            }
            match hs_rx.recv_timeout(CANCEL_POLL) {
                Ok(r) => {
                    s.posix_rename = r?;
                    return Ok(s);
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(closed()),
                Err(_) if Instant::now() >= deadline => {
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "sftp handshake timed out"));
                }
                Err(_) => (),
            }
        }
    }

    pub fn shutdown(&self) {
        self.transport.shutdown();
    }

    pub fn alive(&self) -> bool {
        self.transport.alive.load(Ordering::SeqCst)
    }

    fn timed_out(&self) -> io::Error {
        self.shutdown();
        io::Error::new(io::ErrorKind::TimedOut, "sftp request timed out")
    }

    fn send(&self, kind: u8, body: &[u8]) -> io::Result<Request> {
        self.dispatch(kind, body, None)
    }

    fn dispatch(&self, kind: u8, body: &[u8], cancel: Option<&AtomicBool>) -> io::Result<Request> {
        let deadline = Instant::now() + REPLY_TIMEOUT;
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        let mut pkt = Vec::with_capacity(body.len() + 9);
        put_u32(&mut pkt, (body.len() + 5) as u32);
        pkt.push(kind);
        put_u32(&mut pkt, id);
        pkt.extend_from_slice(body);
        let mut pending = self.transport.pending.lock().unwrap();
        // Every queued packet occupies a pending slot until the router gets
        // its reply, even if the caller has stopped waiting. Thus a free slot
        // also guarantees room in the writer queue.
        loop {
            check_cancel(cancel)?;
            if !self.alive() {
                return Err(closed());
            }
            let left = wait_time(deadline, cancel);
            if left.is_zero() {
                drop(pending);
                return Err(self.timed_out());
            }
            if pending.len() < MAX_PENDING && !pending.contains_key(&id) {
                break;
            }
            pending = self.transport.slot.wait_timeout(pending, left).unwrap().0;
        }
        self.out.try_send(pkt).map_err(|_| closed())?;
        pending.insert(id, tx);
        Ok(Request { rx, deadline })
    }

    fn wait(&self, req: Request) -> io::Result<Reply> {
        self.wait_cancel(&req, None)
    }

    fn wait_cancel(&self, req: &Request, cancel: Option<&AtomicBool>) -> io::Result<Reply> {
        loop {
            check_cancel(cancel)?;
            match req.rx.recv_timeout(wait_time(req.deadline, cancel)) {
                Ok(r) => return Ok(r),
                Err(mpsc::RecvTimeoutError::Disconnected) => return Err(closed()),
                Err(_) if Instant::now() >= req.deadline => {
                    check_cancel(cancel)?;
                    return Err(self.timed_out());
                }
                Err(_) => (),
            }
        }
    }

    fn call(&self, kind: u8, body: &[u8]) -> io::Result<Reply> {
        self.wait(self.send(kind, body)?)
    }

    fn path_req(kind: u8, path: &str) -> (u8, Vec<u8>) {
        let mut b = Vec::new();
        put_str(&mut b, path.as_bytes());
        (kind, b)
    }

    fn expect_ok(r: Reply) -> io::Result<()> {
        match r.kind {
            FXP_STATUS if status_code(&r.body) == FX_OK => Ok(()),
            FXP_STATUS => Err(status_error(&r.body)),
            _ => Err(bad()),
        }
    }

    fn expect_handle(r: Reply) -> io::Result<Vec<u8>> {
        match r.kind {
            FXP_HANDLE => Ok(Rd::new(&r.body).bytes()?.to_vec()),
            FXP_STATUS => Err(status_error(&r.body)),
            _ => Err(bad()),
        }
    }

    fn expect_attrs(r: Reply) -> io::Result<Attrs> {
        match r.kind {
            FXP_ATTRS => Rd::new(&r.body).attrs(),
            FXP_STATUS => Err(status_error(&r.body)),
            _ => Err(bad()),
        }
    }

    pub fn home(&self) -> io::Result<String> {
        if let Some(h) = self.home.get() {
            return Ok(h.clone());
        }
        let h = self.realpath(".")?;
        let _ = self.home.set(h.clone());
        Ok(h)
    }

    pub fn realpath(&self, path: &str) -> io::Result<String> {
        let (k, b) = Self::path_req(FXP_REALPATH, path);
        let r = self.call(k, &b)?;
        match r.kind {
            FXP_NAME => {
                let mut rd = Rd::new(&r.body);
                if rd.u32()? == 0 {
                    return Err(bad());
                }
                String::from_utf8(rd.bytes()?.to_vec()).map_err(|_| bad())
            }
            FXP_STATUS => Err(status_error(&r.body)),
            _ => Err(bad()),
        }
    }

    pub fn stat(&self, path: &str) -> io::Result<Attrs> {
        let (k, b) = Self::path_req(FXP_STAT, path);
        Self::expect_attrs(self.call(k, &b)?)
    }

    pub fn lstat(&self, path: &str) -> io::Result<Attrs> {
        let (k, b) = Self::path_req(FXP_LSTAT, path);
        Self::expect_attrs(self.call(k, &b)?)
    }

    pub fn stat_many(&self, paths: &[String]) -> Vec<io::Result<Attrs>> {
        self.batch_attrs(paths, true, None).collect()
    }

    pub fn lstat_many(&self, paths: &[String]) -> Vec<io::Result<Attrs>> {
        self.batch_attrs(paths, false, None).collect()
    }

    pub(super) fn batch_attrs<'a>(
        &'a self, paths: &'a [String], follow: bool, cancel: Option<&'a AtomicBool>,
    ) -> impl Iterator<Item = io::Result<Attrs>> + 'a {
        let kind = if follow { FXP_STAT } else { FXP_LSTAT };
        paths.chunks(DEPTH).flat_map(move |batch| {
            let requests: Vec<_> = batch.iter().map(|p| {
                self.dispatch(kind, &Self::path_req(kind, p).1, cancel)
            }).collect();
            requests.into_iter().map(move |req| Self::expect_attrs(self.wait_cancel(&req?, cancel)?))
        })
    }

    fn open(&self, path: &str, flags: u32, mode: Option<u32>) -> io::Result<Vec<u8>> {
        let mut b = Vec::new();
        put_str(&mut b, path.as_bytes());
        put_u32(&mut b, flags);
        if flags & OPEN_CREATE != 0 {
            put_u32(&mut b, ATTR_PERMISSIONS);
            put_u32(&mut b, mode.unwrap_or(0o600) & 0o777);
        } else {
            put_u32(&mut b, 0);
        }
        Self::expect_handle(self.call(FXP_OPEN, &b)?)
    }

    pub fn close(&self, handle: &[u8]) -> io::Result<()> {
        let mut b = Vec::new();
        put_str(&mut b, handle);
        Self::expect_ok(self.call(FXP_CLOSE, &b)?)
    }

    pub fn read_dir(
        self: &Arc<Self>, path: &str, max: usize, cancel: Option<&AtomicBool>,
    ) -> io::Result<(Vec<(String, Attrs)>, bool)> {
        let strict = cancel.is_some();
        let (k, b) = Self::path_req(FXP_OPENDIR, path);
        let open = self.dispatch(k, &b, cancel)?;
        let handle = match self.wait_cancel(&open, cancel) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                // OPENDIR may still succeed. Don't abandon the resulting handle.
                let s = self.clone();
                std::thread::spawn(move || {
                    if let Ok(handle) = s.wait(open).and_then(Self::expect_handle) {
                        let _ = s.close(&handle);
                    }
                });
                return Err(e);
            }
            reply => Self::expect_handle(reply?)?,
        };
        let mut hb = Vec::new();
        put_str(&mut hb, &handle);
        let res = (|| {
            let mut out = Vec::new();
            loop {
                let req = self.dispatch(FXP_READDIR, &hb, cancel)?;
                let r = self.wait_cancel(&req, cancel)?;
                match r.kind {
                    FXP_STATUS if status_code(&r.body) == FX_EOF => return Ok((out, false)),
                    FXP_STATUS => return Err(status_error(&r.body)),
                    FXP_NAME => (),
                    _ => return Err(bad()),
                }
                let mut rd = Rd::new(&r.body);
                let count = rd.u32()?;
                if count == 0 {
                    return Err(bad());
                }
                for _ in 0..count {
                    check_cancel(cancel)?;
                    let name = if strict {
                        String::from_utf8(rd.bytes()?.to_vec()).map_err(|_| {
                            io::Error::new(io::ErrorKind::InvalidData, "non-UTF-8 filename in remote directory")
                        })?
                    } else {
                        rd.string()?
                    };
                    rd.bytes()?; // longname
                    let attrs = rd.attrs()?;
                    if name == "." || name == ".." {
                        continue;
                    }
                    if name.is_empty() || name.contains(['/', '\0']) {
                        return Err(bad());
                    }
                    if out.len() == max {
                        return Ok((out, true));
                    }
                    out.push((name, attrs));
                }
            }
        })();
        // CLOSE must be dispatched even on cancellation. If no slot is
        // available, let cleanup wait for it without holding up the caller.
        let close = match self.dispatch(FXP_CLOSE, &hb, cancel) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {
                let s = self.clone();
                std::thread::spawn(move || {
                    let _ = s.close(&handle);
                });
                return Err(e);
            }
            Ok(req) => self.wait_cancel(&req, cancel).and_then(Self::expect_ok),
            Err(e) => Err(e),
        };
        if strict && res.is_ok() {
            close?;
        }
        res
    }

    pub fn mkdir(&self, path: &str) -> io::Result<()> {
        let mut b = Vec::new();
        put_str(&mut b, path.as_bytes());
        put_u32(&mut b, 0);
        Self::expect_ok(self.call(FXP_MKDIR, &b)?)
    }

    pub fn remove(&self, path: &str) -> io::Result<()> {
        let (k, b) = Self::path_req(FXP_REMOVE, path);
        Self::expect_ok(self.call(k, &b)?)
    }

    pub fn publish(&self, from: &str, to: &str, replace: bool) -> io::Result<()> {
        let mut b = Vec::new();
        let kind = if replace {
            if !self.posix_rename {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "server does not support atomic replacement"));
            }
            put_str(&mut b, b"posix-rename@openssh.com");
            FXP_EXTENDED
        } else {
            // SFTP v3 RENAME must fail when the destination exists.
            FXP_RENAME
        };
        put_str(&mut b, from.as_bytes());
        put_str(&mut b, to.as_bytes());
        Self::expect_ok(self.call(kind, &b)?)
    }
}

impl Drop for Sftp {
    fn drop(&mut self) {
        self.shutdown();
    }
}

// ------------------------------------------------------------ streaming

/// Sequential reader with up to `DEPTH` read requests in flight.
pub struct SftpReader {
    s: Arc<Sftp>,
    handle: Vec<u8>,
    next_off: u64,
    /// Exclusive end of data. Sized transfers also check EOF at this offset.
    limit: u64,
    check_size: bool,
    pending: VecDeque<(u64, usize, Request)>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl SftpReader {
    pub fn open_sized(s: Arc<Sftp>, path: &str, size: Option<u64>) -> io::Result<Self> {
        let mut reader = Self::open_limited(s, path, size.unwrap_or(u64::MAX))?;
        reader.check_size = size.is_some();
        Ok(reader)
    }

    pub fn open_limited(s: Arc<Sftp>, path: &str, limit: u64) -> io::Result<Self> {
        Self::open_range(s, path, 0, limit)
    }

    pub fn open_range(s: Arc<Sftp>, path: &str, start: u64, limit: u64) -> io::Result<Self> {
        let handle = s.open(path, OPEN_READ, None)?;
        Ok(SftpReader {
            s, handle, next_off: start, limit, check_size: false,
            pending: VecDeque::new(), buf: Vec::new(), pos: 0, eof: false,
        })
    }

    fn request(&self, off: u64, len: usize) -> io::Result<Request> {
        let mut b = Vec::new();
        put_str(&mut b, &self.handle);
        put_u64(&mut b, off);
        put_u32(&mut b, len as u32);
        self.s.send(FXP_READ, &b)
    }

    fn fill(&mut self) -> io::Result<()> {
        // Don't speculate a whole window before an unknown-size file has
        // returned even one full chunk.
        let probing = self.limit == u64::MAX && self.next_off <= CHUNK as u64 && self.buf.len() < CHUNK;
        let depth = if probing { 1 } else { DEPTH };
        while self.pending.len() < depth && self.next_off < self.limit {
            let off = self.next_off;
            let len = (self.limit - off).min(CHUNK as u64) as usize;
            let req = self.request(off, len)?;
            self.pending.push_back((off, len, req));
            self.next_off += len as u64;
        }
        // Pipeline a single-byte growth probe alongside the last data range.
        if self.check_size && self.pending.len() < depth && self.pending.back().is_none_or(|p| p.0 < self.limit) {
            let req = self.request(self.limit, 1)?;
            self.pending.push_back((self.limit, 1, req));
        }
        let Some((off, len, rx)) = self.pending.pop_front() else {
            self.eof = true;
            return Ok(());
        };
        let r = self.s.wait(rx)?;
        match r.kind {
            FXP_DATA if off == self.limit => Err(io::Error::other("source file grew during transfer")),
            FXP_DATA => {
                let data = Rd::new(&r.body).bytes()?.to_vec();
                if data.is_empty() || data.len() > len {
                    return Err(bad());
                }
                if data.len() < len {
                    // Repair just the gap, ahead of the already queued ranges.
                    let start = off + data.len() as u64;
                    let missing = len - data.len();
                    let req = self.request(start, missing)?;
                    self.pending.push_front((start, missing, req));
                }
                self.buf = data;
                self.pos = 0;
                Ok(())
            }
            FXP_STATUS if status_code(&r.body) == FX_EOF => {
                if self.check_size && off < self.limit {
                    return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "source file shrank during transfer"));
                }
                self.eof = true;
                self.pending.clear();
                Ok(())
            }
            FXP_STATUS => Err(status_error(&r.body)),
            _ => Err(bad()),
        }
    }
}

impl Read for SftpReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.pos >= self.buf.len() {
            if self.eof && self.pending.is_empty() {
                return Ok(0);
            }
            self.fill()?;
            if self.eof && self.pos >= self.buf.len() {
                return Ok(0);
            }
        }
        let n = out.len().min(self.buf.len() - self.pos);
        out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

impl Drop for SftpReader {
    fn drop(&mut self) {
        let _ = self.s.close(&self.handle);
    }
}

/// Sequential writer with up to `DEPTH` write requests in flight.
pub struct SftpWriter {
    s: Arc<Sftp>,
    handle: Vec<u8>,
    off: u64,
    pending: VecDeque<Request>,
    buf: Vec<u8>,
    closed: bool,
}

impl SftpWriter {
    pub fn create(s: Arc<Sftp>, path: &str, mode: Option<u32>) -> io::Result<Self> {
        let flags = OPEN_WRITE | OPEN_CREATE | OPEN_EXCL;
        let handle = s.open(path, flags, mode)?;
        Ok(SftpWriter { s, handle, off: 0, pending: VecDeque::new(), buf: Vec::new(), closed: false })
    }

    fn send_chunk(&mut self, n: usize) -> io::Result<()> {
        let mut b = Vec::with_capacity(n + 32);
        put_str(&mut b, &self.handle);
        put_u64(&mut b, self.off);
        put_str(&mut b, &self.buf[..n]);
        let rx = self.s.send(FXP_WRITE, &b)?;
        self.buf.drain(..n);
        self.off += n as u64;
        self.pending.push_back(rx);
        while self.pending.len() >= DEPTH {
            let rx = self.pending.pop_front().unwrap();
            Sftp::expect_ok(self.s.wait(rx)?)?;
        }
        Ok(())
    }

    /// Flush everything and close the handle, reporting any write error.
    pub fn finish(&mut self) -> io::Result<()> {
        self.flush()?;
        self.closed = true;
        self.s.close(&self.handle)
    }
}

impl Write for SftpWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.extend_from_slice(data);
        while self.buf.len() >= CHUNK {
            self.send_chunk(CHUNK)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if !self.buf.is_empty() {
            let n = self.buf.len();
            self.send_chunk(n)?;
        }
        while let Some(rx) = self.pending.pop_front() {
            Sftp::expect_ok(self.s.wait(rx)?)?;
        }
        Ok(())
    }
}

impl Drop for SftpWriter {
    fn drop(&mut self) {
        if !self.closed {
            let _ = self.s.close(&self.handle);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    #[cfg(unix)]
    fn mock_session() -> (Arc<Sftp>, std::os::unix::net::UnixStream) {
        use std::os::unix::net::UnixStream;
        let (client, mut server) = UnixStream::pair().unwrap();
        server.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        server.write_all(&[0, 0, 0, 5, FXP_VERSION, 0, 0, 0, 3]).unwrap();
        let stop = client.try_clone().unwrap();
        let s = Sftp::start(client.try_clone().unwrap(), client, &|| false, move || {
            let _ = stop.shutdown(std::net::Shutdown::Both);
        }).unwrap();
        assert_eq!(read_packet(&mut server).unwrap().0, FXP_INIT);
        (Arc::new(s), server)
    }

    #[cfg(unix)]
    #[test]
    fn short_read_repairs_only_the_gap() {
        let (s, mut server) = mock_session();
        let worker = std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let mut reader = SftpReader::open_limited(s, "file", CHUNK as u64 + 3).unwrap();
            reader.read_to_end(&mut bytes).unwrap();
            bytes
        });
        let mut reply = |kind, response, range, data: &[u8]| {
            let (k, req) = read_packet(&mut server).unwrap();
            assert_eq!(k, kind);
            let mut rd = Rd::new(&req);
            let id = rd.u32().unwrap();
            rd.bytes().unwrap();
            if let Some(range) = range {
                assert_eq!((rd.u64().unwrap(), rd.u32().unwrap()), range);
            }
            let mut packet = Vec::new();
            put_u32(&mut packet, 9 + data.len() as u32);
            packet.push(response);
            put_u32(&mut packet, id);
            put_str(&mut packet, data); // empty string encodes FX_OK for CLOSE
            server.write_all(&packet).unwrap();
        };
        reply(FXP_OPEN, FXP_HANDLE, None, b"h");
        reply(FXP_READ, FXP_DATA, Some((0, CHUNK as u32)), &vec![1; CHUNK - 2]);
        reply(FXP_READ, FXP_DATA, Some((CHUNK as u64, 3)), b"end");
        reply(FXP_READ, FXP_DATA, Some((CHUNK as u64 - 2, 2)), b"ab");
        reply(FXP_CLOSE, FXP_STATUS, None, b"");
        let data = worker.join().unwrap();
        assert_eq!(&data[CHUNK - 2..], b"abend");
    }

    #[cfg(unix)]
    #[test]
    fn blocked_output_has_a_deadline_and_wakes_other_waiters() {
        let (s, _server) = mock_session();
        assert_eq!(s.publish("a", "b", true).unwrap_err().kind(), io::ErrorKind::Unsupported);
        let mut first = s.send(FXP_WRITE, &vec![0; 1024 * 1024]).unwrap();
        let second = s.send(FXP_STAT, &[]).unwrap();
        for _ in 2..MAX_PENDING {
            s.send(FXP_STAT, &[]).unwrap();
        }
        let waiter = {
            let s = s.clone();
            std::thread::spawn(move || s.send(FXP_STAT, &[]).err().unwrap().kind())
        };
        first.deadline = Instant::now();
        assert_eq!(s.wait(first).err().unwrap().kind(), io::ErrorKind::TimedOut);
        assert_eq!(s.wait(second).err().unwrap().kind(), io::ErrorKind::BrokenPipe);
        assert_eq!(waiter.join().unwrap(), io::ErrorKind::BrokenPipe);
        assert!(!s.alive());
    }

    #[cfg(unix)]
    fn reply(server: &mut std::os::unix::net::UnixStream, req: &[u8], kind: u8, body: &[u8]) {
        let mut packet = Vec::new();
        put_u32(&mut packet, 5 + body.len() as u32);
        packet.push(kind);
        packet.extend_from_slice(&req[..4]);
        packet.extend_from_slice(body);
        server.write_all(&packet).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn close_waits_for_a_slot_in_a_full_pipeline() {
        let (s, mut server) = mock_session();
        for _ in 0..MAX_PENDING {
            s.send(FXP_STAT, &[]).unwrap();
        }
        let (tx, rx) = mpsc::channel();
        let worker = s.clone();
        std::thread::spawn(move || tx.send(worker.close(b"h")).unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let (worker, flag) = (s.clone(), cancel.clone());
        let (list_tx, list_rx) = mpsc::channel();
        std::thread::spawn(move || list_tx.send(worker.read_dir("/", 10, Some(&flag))).unwrap());
        let mut last = Vec::new();
        for _ in 0..MAX_PENDING {
            let (kind, req) = read_packet(&mut server).unwrap();
            assert_eq!(kind, FXP_STAT);
            last = req;
        }
        assert!(matches!(rx.recv_timeout(CANCEL_POLL), Err(mpsc::RecvTimeoutError::Timeout)));
        assert_eq!(s.transport.pending.lock().unwrap().len(), MAX_PENDING);
        cancel.store(true, Ordering::SeqCst);
        let err = list_rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        reply(&mut server, &last, FXP_ATTRS, &[0; 4]);
        let (kind, req) = read_packet(&mut server).unwrap();
        assert_eq!(kind, FXP_CLOSE);
        reply(&mut server, &req, FXP_STATUS, &FX_OK.to_be_bytes());
        rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap();
        assert!(s.alive());
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_list_closes_only_its_own_handle() {
        for stage in [FXP_OPENDIR, FXP_READDIR, FXP_CLOSE] {
            let (s, mut server) = mock_session();
            let unrelated = s.send(FXP_STAT, &[]).unwrap();
            let (_, stat) = read_packet(&mut server).unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = mpsc::channel();
            let (worker, flag) = (s.clone(), cancel.clone());
            std::thread::spawn(move || tx.send(worker.read_dir("/", 10, Some(&flag))).unwrap());
            let (kind, open) = read_packet(&mut server).unwrap();
            assert_eq!(kind, FXP_OPENDIR);
            let interrupt = || {
                cancel.store(true, Ordering::SeqCst);
                let err = rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err();
                assert_eq!(err.kind(), io::ErrorKind::Interrupted);
            };
            if stage == FXP_OPENDIR {
                interrupt();
            }
            reply(&mut server, &open, FXP_HANDLE, b"\0\0\0\x01h");
            if stage != FXP_OPENDIR {
                let (kind, read) = read_packet(&mut server).unwrap();
                assert_eq!(kind, FXP_READDIR);
                if stage == FXP_READDIR {
                    interrupt();
                }
                reply(&mut server, &read, FXP_STATUS, &FX_EOF.to_be_bytes());
            }
            let (kind, close) = read_packet(&mut server).unwrap();
            assert_eq!(kind, FXP_CLOSE);
            assert_eq!(&close[4..], b"\0\0\0\x01h");
            if stage == FXP_CLOSE {
                interrupt();
            }
            reply(&mut server, &close, FXP_STATUS, &FX_OK.to_be_bytes());
            reply(&mut server, &stat, FXP_ATTRS, &[0; 4]);
            assert_eq!(s.wait(unrelated).unwrap().kind, FXP_ATTRS);
            assert!(s.transport.pending.lock().unwrap().is_empty());
            assert!(s.alive());
        }
    }

    #[cfg(unix)]
    #[test]
    fn cancelled_metadata_wait_does_not_issue_another_batch() {
        let (s, mut server) = mock_session();
        let cancel = Arc::new(AtomicBool::new(false));
        let (worker, flag) = (s.clone(), cancel.clone());
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let paths = vec!["file".to_string(); DEPTH + 1];
            let result: io::Result<Vec<_>> = worker.batch_attrs(&paths, false, Some(&flag)).collect();
            tx.send(result).unwrap();
        });
        for _ in 0..DEPTH {
            assert_eq!(read_packet(&mut server).unwrap().0, FXP_LSTAT);
        }
        cancel.store(true, Ordering::SeqCst);
        assert_eq!(rx.recv_timeout(Duration::from_secs(2)).unwrap().unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(s.next.load(Ordering::Relaxed), DEPTH as u32 + 1);
        assert!(s.alive());
    }

    /// Talks to a local OpenSSH `sftp-server` when one is installed.
    fn server() -> Option<(std::process::Child, Arc<Sftp>)> {
        let bin = ["/usr/lib/openssh/sftp-server", "/usr/lib/sftp-server", "/usr/libexec/sftp-server"]
            .into_iter()
            .find(|p| std::path::Path::new(p).exists())?;
        let mut child = Command::new(bin)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let out = child.stdout.take().unwrap();
        let inp = child.stdin.take().unwrap();
        let s = Sftp::start(out, inp, &|| false, || ()).unwrap();
        Some((child, Arc::new(s)))
    }

    #[test]
    fn roundtrip_with_local_sftp_server() {
        let Some((mut child, s)) = server() else {
            eprintln!("no sftp-server, skipping");
            return;
        };
        let dir = std::env::temp_dir().join(format!("sshy-sftp-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let d = dir.to_string_lossy().to_string();
        s.mkdir(&d).unwrap();
        assert!(s.stat(&d).unwrap().is_dir());

        // A file bigger than the pipeline (DEPTH * CHUNK) with uneven size.
        let data: Vec<u8> = (0..(DEPTH * CHUNK * 2 + 12345)).map(|i| (i * 7 % 251) as u8).collect();
        let f = format!("{d}/a.bin");
        let mut w = SftpWriter::create(s.clone(), &format!("{f}.part"), Some(0o700)).unwrap();
        w.write_all(&data).unwrap();
        w.finish().unwrap();
        s.publish(&format!("{f}.part"), &f, false).unwrap();
        assert_eq!(s.stat(&f).unwrap().size, Some(data.len() as u64));

        let mut back = Vec::new();
        SftpReader::open_sized(s.clone(), &f, Some(data.len() as u64)).unwrap().read_to_end(&mut back).unwrap();
        assert_eq!(back, data);

        // Partial read, as for previews.
        let mut head = Vec::new();
        SftpReader::open_limited(s.clone(), &f, 100).unwrap().take(100).read_to_end(&mut head).unwrap();
        assert_eq!(head, data[..100]);
        let mut small = Vec::new();
        SftpReader::open_sized(s.clone(), &f, None).unwrap().take(3).read_to_end(&mut small).unwrap();
        assert_eq!(small, data[..3]);

        // Rename replaces an existing file.
        std::fs::write(dir.join("b.txt"), "old").unwrap();
        std::fs::write(dir.join("c.txt"), "new").unwrap();
        let b = format!("{d}/b.txt");
        assert!(SftpWriter::create(s.clone(), &b, None).is_err());
        assert!(s.publish(&format!("{d}/c.txt"), &b, false).is_err());
        assert_eq!(std::fs::read_to_string(&b).unwrap(), "old");
        for expected in [0, 2, 4] {
            let mut reader = SftpReader::open_sized(s.clone(), &b, Some(expected)).unwrap();
            assert!(reader.read_to_end(&mut Vec::new()).is_err());
        }
        let before = s.next.load(Ordering::Relaxed);
        let mut tiny = Vec::new();
        SftpReader::open_sized(s.clone(), &b, Some(3)).unwrap().read_to_end(&mut tiny).unwrap();
        assert_eq!(tiny, b"old");
        assert_eq!(s.next.load(Ordering::Relaxed) - before, 4); // open, read, growth check, close
        s.publish(&format!("{d}/c.txt"), &b, true).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new");

        let mut names: Vec<_> = s.read_dir(&d, 100, None).unwrap().0.into_iter().map(|(n, _)| n).collect();
        names.sort();
        assert_eq!(names, ["a.bin", "b.txt"]);
        let cancel = AtomicBool::new(false);
        let (one, truncated) = s.read_dir(&d, 1, Some(&cancel)).unwrap();
        assert!(one.len() == 1 && truncated);
        assert!(!s.read_dir(&d, 2, Some(&cancel)).unwrap().1);
        #[cfg(unix)]
        {
            use std::os::unix::ffi::OsStrExt;
            std::fs::write(dir.join(std::ffi::OsStr::from_bytes(b"\xff")), b"").unwrap();
            assert_eq!(s.read_dir(&d, 3, Some(&cancel)).unwrap_err().kind(), io::ErrorKind::InvalidData);
            assert_eq!(s.read_dir(&d, 3, None).unwrap().0.len(), 3);
        }

        let e = s.stat(&format!("{d}/missing")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(!s.realpath(".").unwrap().is_empty());

        drop(s);
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
