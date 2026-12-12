//! Minimal SFTP v3 client speaking over a child process's stdin/stdout
//! (`ssh -s <host> sftp`). The SSH transport stays the system `ssh`.
//!
//! Requests are multiplexed by id: a reader thread routes each reply to the
//! channel of the request waiting for it, so reads and writes can be
//! pipelined (many requests in flight) for reasonable throughput.

use std::collections::{HashMap, VecDeque};
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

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
pub const OPEN_TRUNCATE: u32 = 0x10;

const ATTR_SIZE: u32 = 0x01;
const ATTR_UIDGID: u32 = 0x02;
const ATTR_PERMISSIONS: u32 = 0x04;
const ATTR_ACMODTIME: u32 = 0x08;
const ATTR_EXTENDED: u32 = 0x8000_0000;

/// Bytes per read/write request (every server must accept 32 KiB).
const CHUNK: usize = 32 * 1024;
/// Requests kept in flight while streaming a file.
const DEPTH: usize = 32;
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);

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
    pub fn is_link(&self) -> bool {
        self.file_type() == 0o120000
    }
}

struct Reply {
    kind: u8,
    body: Vec<u8>,
}

type Pending = Arc<Mutex<HashMap<u32, mpsc::Sender<Reply>>>>;

pub struct Sftp {
    out: Mutex<Box<dyn Write + Send>>,
    pending: Pending,
    next: AtomicU32,
    alive: Arc<AtomicBool>,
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
    ) -> io::Result<Sftp> {
        let mut init = Vec::new();
        put_u32(&mut init, 5);
        init.push(FXP_INIT);
        put_u32(&mut init, 3);
        output.write_all(&init)?;
        output.flush()?;

        let pending: Pending = Arc::default();
        let alive = Arc::new(AtomicBool::new(true));
        let (hs_tx, hs_rx) = mpsc::channel::<io::Result<bool>>();
        {
            let pending = pending.clone();
            let alive = alive.clone();
            std::thread::spawn(move || {
                let version = read_packet(&mut input).and_then(|(kind, body)| {
                    if kind != FXP_VERSION {
                        return Err(bad());
                    }
                    let mut r = Rd::new(&body);
                    r.u32()?;
                    let mut posix_rename = false;
                    while let (Ok(name), Ok(_)) = (r.string(), r.bytes()) {
                        posix_rename |= name == "posix-rename@openssh.com";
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
                        let tx = pending.lock().unwrap().remove(&id);
                        if let Some(tx) = tx {
                            let _ = tx.send(Reply { kind, body: body[4..].to_vec() });
                        }
                    }
                }
                alive.store(false, Ordering::SeqCst);
                // Dropping the senders wakes every waiting request with an error.
                pending.lock().unwrap().clear();
            });
        }
        let posix_rename = match hs_rx.recv_timeout(HANDSHAKE_TIMEOUT) {
            Ok(r) => r?,
            Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "sftp handshake timed out")),
        };
        Ok(Sftp {
            out: Mutex::new(Box::new(output)),
            pending,
            next: AtomicU32::new(1),
            alive,
            posix_rename,
        })
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::SeqCst)
    }

    fn send(&self, kind: u8, body: &[u8]) -> io::Result<mpsc::Receiver<Reply>> {
        if !self.alive() {
            return Err(closed());
        }
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::channel();
        self.pending.lock().unwrap().insert(id, tx);
        let mut pkt = Vec::with_capacity(body.len() + 9);
        put_u32(&mut pkt, (body.len() + 5) as u32);
        pkt.push(kind);
        put_u32(&mut pkt, id);
        pkt.extend_from_slice(body);
        let res = {
            let mut out = self.out.lock().unwrap();
            out.write_all(&pkt).and_then(|_| out.flush())
        };
        if let Err(e) = res {
            self.pending.lock().unwrap().remove(&id);
            self.alive.store(false, Ordering::SeqCst);
            return Err(e);
        }
        Ok(rx)
    }

    fn wait(&self, rx: mpsc::Receiver<Reply>) -> io::Result<Reply> {
        match rx.recv_timeout(REPLY_TIMEOUT) {
            Ok(r) => Ok(r),
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Mark the session dead so the next request closes and reconnects cleanly.
                self.alive.store(false, Ordering::SeqCst);
                self.pending.lock().unwrap().clear();
                Err(io::Error::new(io::ErrorKind::TimedOut, "sftp request timed out"))
            }
            Err(_) => Err(closed()),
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

    pub fn realpath(&self, path: &str) -> io::Result<String> {
        let (k, b) = Self::path_req(FXP_REALPATH, path);
        let r = self.call(k, &b)?;
        match r.kind {
            FXP_NAME => {
                let mut rd = Rd::new(&r.body);
                if rd.u32()? == 0 {
                    return Err(bad());
                }
                rd.string()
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

    /// `stat` many paths with all requests in flight at once.
    pub fn stat_many(&self, paths: &[String]) -> Vec<io::Result<Attrs>> {
        let rxs: Vec<_> = paths
            .iter()
            .map(|p| {
                let (k, b) = Self::path_req(FXP_STAT, p);
                self.send(k, &b)
            })
            .collect();
        rxs.into_iter()
            .map(|rx| Self::expect_attrs(self.wait(rx?)?))
            .collect()
    }

    pub fn open(&self, path: &str, flags: u32) -> io::Result<Vec<u8>> {
        let mut b = Vec::new();
        put_str(&mut b, path.as_bytes());
        put_u32(&mut b, flags);
        if flags & OPEN_CREATE != 0 {
            put_u32(&mut b, ATTR_PERMISSIONS);
            put_u32(&mut b, 0o644);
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

    pub fn read_dir(&self, path: &str, max: usize) -> io::Result<(Vec<(String, Attrs)>, bool)> {
        let (k, b) = Self::path_req(FXP_OPENDIR, path);
        let handle = Self::expect_handle(self.call(k, &b)?)?;
        let mut hb = Vec::new();
        put_str(&mut hb, &handle);
        let mut out = Vec::new();
        let mut truncated = false;
        let res = loop {
            if out.len() >= max {
                truncated = true;
                break Ok(());
            }
            let r = match self.call(FXP_READDIR, &hb) {
                Ok(r) => r,
                Err(e) => break Err(e),
            };
            match r.kind {
                FXP_NAME => {
                    let mut rd = Rd::new(&r.body);
                    let parsed = (|| -> io::Result<()> {
                        for _ in 0..rd.u32()? {
                            let name = rd.string()?;
                            rd.bytes()?; // longname
                            let attrs = rd.attrs()?;
                            if name != "." && name != ".." {
                                out.push((name, attrs));
                            }
                        }
                        Ok(())
                    })();
                    if let Err(e) = parsed {
                        break Err(e);
                    }
                }
                FXP_STATUS if status_code(&r.body) == FX_EOF => break Ok(()),
                FXP_STATUS => break Err(status_error(&r.body)),
                _ => break Err(bad()),
            }
        };
        let _ = self.close(&handle);
        res.map(|_| {
            out.truncate(max);
            (out, truncated)
        })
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

    /// Rename, replacing `to` if it exists.
    pub fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let mut b = Vec::new();
        if self.posix_rename {
            put_str(&mut b, b"posix-rename@openssh.com");
            put_str(&mut b, from.as_bytes());
            put_str(&mut b, to.as_bytes());
            return Self::expect_ok(self.call(FXP_EXTENDED, &b)?);
        }
        // Plain SFTP v3 rename refuses to replace an existing file.
        if self.lstat(to).is_ok() {
            self.remove(to)?;
        }
        put_str(&mut b, from.as_bytes());
        put_str(&mut b, to.as_bytes());
        Self::expect_ok(self.call(FXP_RENAME, &b)?)
    }
}

// ------------------------------------------------------------ streaming

/// Sequential reader with up to `DEPTH` read requests in flight.
pub struct SftpReader {
    s: Arc<Sftp>,
    handle: Vec<u8>,
    next_off: u64,
    /// Never request data past this offset (previews read only a prefix).
    limit: u64,
    pending: VecDeque<(u64, usize, mpsc::Receiver<Reply>)>,
    buf: Vec<u8>,
    pos: usize,
    eof: bool,
}

impl SftpReader {
    pub fn open(s: Arc<Sftp>, path: &str) -> io::Result<Self> {
        Self::open_limited(s, path, u64::MAX)
    }

    pub fn open_limited(s: Arc<Sftp>, path: &str, limit: u64) -> io::Result<Self> {
        Self::open_range(s, path, 0, limit)
    }

    pub fn open_range(s: Arc<Sftp>, path: &str, start: u64, limit: u64) -> io::Result<Self> {
        let handle = s.open(path, OPEN_READ)?;
        Ok(SftpReader { s, handle, next_off: start, limit, pending: VecDeque::new(), buf: Vec::new(), pos: 0, eof: false })
    }

    fn request(&mut self, off: u64) -> io::Result<()> {
        let mut b = Vec::new();
        put_str(&mut b, &self.handle);
        put_u64(&mut b, off);
        put_u32(&mut b, CHUNK as u32);
        let rx = self.s.send(FXP_READ, &b)?;
        self.pending.push_back((off, CHUNK, rx));
        Ok(())
    }

    fn fill(&mut self) -> io::Result<()> {
        while !self.eof && self.pending.len() < DEPTH && self.next_off < self.limit {
            let off = self.next_off;
            self.request(off)?;
            self.next_off += CHUNK as u64;
        }
        let Some((off, len, rx)) = self.pending.pop_front() else {
            self.eof = true;
            return Ok(());
        };
        let r = self.s.wait(rx)?;
        match r.kind {
            FXP_DATA => {
                let data = Rd::new(&r.body).bytes()?.to_vec();
                if data.is_empty() {
                    self.eof = true;
                    self.pending.clear();
                } else if data.len() < len {
                    // Short read: re-request the rest of the file from here.
                    self.pending.clear();
                    self.next_off = off + data.len() as u64;
                }
                self.buf = data;
                self.pos = 0;
                Ok(())
            }
            FXP_STATUS if status_code(&r.body) == FX_EOF => {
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
    pending: VecDeque<mpsc::Receiver<Reply>>,
    buf: Vec<u8>,
    closed: bool,
}

impl SftpWriter {
    pub fn create(s: Arc<Sftp>, path: &str) -> io::Result<Self> {
        let handle = s.open(path, OPEN_WRITE | OPEN_CREATE | OPEN_TRUNCATE)?;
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
        let s = Sftp::start(out, inp).ok()?;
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
        let mut w = SftpWriter::create(s.clone(), &format!("{f}.part")).unwrap();
        w.write_all(&data).unwrap();
        w.finish().unwrap();
        s.rename(&format!("{f}.part"), &f).unwrap();
        assert_eq!(s.stat(&f).unwrap().size, Some(data.len() as u64));

        let mut back = Vec::new();
        SftpReader::open(s.clone(), &f).unwrap().read_to_end(&mut back).unwrap();
        assert_eq!(back, data);

        // Partial read, as for previews.
        let mut head = Vec::new();
        SftpReader::open_limited(s.clone(), &f, 100).unwrap().take(100).read_to_end(&mut head).unwrap();
        assert_eq!(head, data[..100]);
        let mut small = Vec::new();
        SftpReader::open(s.clone(), &format!("{d}/a.bin")).unwrap().take(3).read_to_end(&mut small).unwrap();
        assert_eq!(small, data[..3]);

        // Rename replaces an existing file.
        std::fs::write(dir.join("b.txt"), "old").unwrap();
        std::fs::write(dir.join("c.txt"), "new").unwrap();
        s.rename(&format!("{d}/c.txt"), &format!("{d}/b.txt")).unwrap();
        assert_eq!(std::fs::read_to_string(dir.join("b.txt")).unwrap(), "new");

        let mut names: Vec<_> = s.read_dir(&d, 100).unwrap().0.into_iter().map(|(n, _)| n).collect();
        names.sort();
        assert_eq!(names, ["a.bin", "b.txt"]);
        let (one, truncated) = s.read_dir(&d, 1).unwrap();
        assert!(one.len() == 1 && truncated);

        let e = s.stat(&format!("{d}/missing")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::NotFound);
        assert!(!s.realpath(".").unwrap().is_empty());

        drop(s);
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
