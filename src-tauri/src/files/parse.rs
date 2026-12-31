//! Parsers for git and search output (shared by local and remote hosts).

use serde::Serialize;

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    /// Path relative to the repository root.
    pub rel: String,
    /// Absolute path (filled in by the caller).
    pub path: String,
    /// Path before a rename / copy.
    pub from: Option<String>,
    /// One of M A D R C U ? (untracked).
    pub status: char,
    pub staged: bool,
    pub unstaged: bool,
    /// The working-tree column can differ from the index column (e.g. AM).
    #[serde(skip)]
    pub worktree_status: char,
    pub added: Option<u64>,
    pub removed: Option<u64>,
}

#[derive(Debug, Default, PartialEq)]
pub struct Branch {
    pub branch: Option<String>,
    pub upstream: Option<String>,
    pub ahead: u32,
    pub behind: u32,
}

/// `## main...origin/main [ahead 1, behind 2]`, `## HEAD (no branch)`,
/// `## No commits yet on main`.
pub fn parse_branch_header(h: &str) -> Branch {
    let h = h.trim_start_matches("## ");
    let mut b = Branch::default();
    let (head, track) = match h.find(" [") {
        Some(i) => (&h[..i], Some(h[i + 2..].trim_end_matches(']'))),
        None => (h, None),
    };
    let head = head.strip_prefix("No commits yet on ").or_else(|| head.strip_prefix("Initial commit on ")).unwrap_or(head);
    if head.starts_with("HEAD (no branch)") {
        b.branch = None;
    } else if let Some((local, up)) = head.split_once("...") {
        b.branch = Some(local.to_string());
        b.upstream = Some(up.to_string());
    } else {
        b.branch = Some(head.to_string());
    }
    for part in track.unwrap_or("").split(", ") {
        if let Some(n) = part.strip_prefix("ahead ") {
            b.ahead = n.parse().unwrap_or(0);
        } else if let Some(n) = part.strip_prefix("behind ") {
            b.behind = n.parse().unwrap_or(0);
        }
    }
    b
}

/// `git status --porcelain=v1 -z --branch`.
pub fn parse_status(out: &str) -> (Branch, Vec<Change>) {
    let mut branch = Branch::default();
    let mut changes = Vec::new();
    let mut it = out.split('\0');
    while let Some(rec) = it.next() {
        if rec.is_empty() {
            continue;
        }
        if rec.starts_with("## ") {
            branch = parse_branch_header(rec);
            continue;
        }
        if rec.len() < 4 {
            continue;
        }
        let x = rec.as_bytes()[0] as char;
        let y = rec.as_bytes()[1] as char;
        let rel = rec[3..].to_string();
        // Renames and copies are followed by the original path.
        let from = if x == 'R' || x == 'C' || y == 'R' || y == 'C' { it.next().map(str::to_string) } else { None };
        let status = if x == '?' {
            '?'
        } else if x == 'U' || y == 'U' || (x == 'A' && y == 'A') || (x == 'D' && y == 'D') {
            'U'
        } else if x != ' ' {
            x
        } else {
            y
        };
        if x == '!' {
            continue;
        }
        changes.push(Change {
            rel,
            path: String::new(),
            from,
            status,
            staged: x != ' ' && x != '?',
            unstaged: y != ' ',
            worktree_status: y,
            added: None,
            removed: None,
        });
    }
    (branch, changes)
}

/// `git diff --numstat -z`: (path, added, removed); binary files have no counts.
pub fn parse_numstat(out: &str) -> Vec<(String, Option<u64>, Option<u64>)> {
    let mut res = Vec::new();
    let mut it = out.split('\0');
    while let Some(rec) = it.next() {
        if rec.is_empty() {
            continue;
        }
        let mut parts = rec.splitn(3, '\t');
        let (Some(a), Some(r), Some(p)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let path = if p.is_empty() {
            // Rename: "<a>\t<r>\t\0<old>\0<new>"
            let _old = it.next();
            it.next().unwrap_or("").to_string()
        } else {
            p.to_string()
        };
        res.push((path, a.parse().ok(), r.parse().ok()));
    }
    res
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Commit {
    pub hash: String,
    pub short: String,
    pub author: String,
    pub time: u64,
    pub subject: String,
    /// The file's repository path in that commit.
    pub path: Option<String>,
}

/// `git log --name-only -z --format=%x00%H%x00%h%x00%an%x00%at%x00%s`.
/// An empty field starts each commit. Git inserts one LF before the first path.
pub fn parse_log(out: &str) -> Vec<Commit> {
    let mut fields = out.split_terminator('\0').peekable();
    let mut commits = Vec::new();
    while fields.next() == Some("") {
        let (Some(hash), Some(short), Some(author), Some(time), Some(subject)) =
            (fields.next(), fields.next(), fields.next(), fields.next(), fields.next()) else { break };
        let mut path = None;
        while let Some(name) = fields.next_if(|s| !s.is_empty()) {
            let name = if path.is_none() { name.strip_prefix('\n').unwrap_or(name) } else { name };
            path = Some(name.to_string());
        }
        commits.push(Commit {
            hash: hash.into(), short: short.into(), author: author.into(), time: time.parse().unwrap_or(0), subject: subject.into(), path,
        });
    }
    commits
}

/// `git diff[-tree] --raw --no-abbrev -M -z`. Rename/copy records have two
/// paths; the object IDs already refer to the correct sides of the move.
pub fn diff_objects<'a>(out: &'a str, path: &str) -> Option<(char, &'a str, &'a str)> {
    let mut fields = out.split_terminator('\0');
    while let Some(header) = fields.next() {
        let mut meta = header.strip_prefix(':')?.split_whitespace().skip(2);
        let (old, new, status) = (meta.next()?, meta.next()?, meta.next()?.chars().next()?);
        let first = fields.next()?;
        let dest = if matches!(status, 'R' | 'C') { fields.next()? } else { first };
        if dest == path {
            return Some((status, old, new));
        }
    }
    None
}

// ------------------------------------------------------------------ search

pub const MAX_PREVIEW_CHARS: usize = 240;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Match {
    pub line: u64,
    pub text: String,
    /// UTF-16 offsets into `text` (what JS strings index).
    pub ranges: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct FileMatches {
    /// Path relative to the search root.
    pub rel: String,
    /// Absolute path (filled in by the caller).
    pub path: String,
    pub matches: Vec<Match>,
}

fn utf16_index(s: &str, byte: usize) -> usize {
    let mut b = byte.min(s.len());
    while !s.is_char_boundary(b) {
        b -= 1;
    }
    s[..b].encode_utf16().count()
}

/// A match line clipped to MAX_PREVIEW_CHARS around its first match, with
/// byte ranges turned into UTF-16 ranges.
pub fn make_match(line: u64, text: &str, byte_ranges: &[(usize, usize)]) -> Match {
    let text = text.trim_end_matches(['\n', '\r']);
    let first = text.floor_char_boundary(byte_ranges.first().map_or(0, |r| r.0));
    let start_b = if text.chars().nth(MAX_PREVIEW_CHARS).is_some() {
        text[..first].char_indices().rev().nth(39).map_or(0, |(i, _)| i)
    } else {
        0
    };
    let end_b = text[start_b..].char_indices().nth(MAX_PREVIEW_CHARS).map_or(text.len(), |(i, _)| start_b + i);
    let prefix = if start_b == 0 { "" } else { "…" };
    let body = &text[start_b..end_b];
    let shown = format!("{prefix}{body}");
    let off = prefix.encode_utf16().count();
    let ranges = byte_ranges
        .iter()
        .filter(|&&(s, e)| e > start_b && s < end_b && s <= e)
        .map(|&(s, e)| {
            let s = s.max(start_b) - start_b;
            let e = e.min(end_b) - start_b;
            (off + utf16_index(body, s), off + utf16_index(body, e))
        })
        .collect();
    Match { line, text: shown, ranges }
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "lowercase")]
enum RgText {
    Text(String),
    Bytes(String),
}

impl RgText {
    fn decode(self) -> String {
        match self {
            Self::Text(s) => s,
            Self::Bytes(s) => String::from_utf8_lossy(&base64_decode(&s)).into_owned(),
        }
    }
}

fn base64_decode(s: &str) -> Vec<u8> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for c in s.bytes() {
        let Some(v) = val(c) else { continue };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

/// Search limits.
pub const MAX_MATCHES: usize = 1000;
pub const MAX_FILES: usize = 300;
pub const MAX_PER_FILE: usize = 50;

/// Accumulates matches by file within the limits.
#[derive(Default)]
pub struct Collector {
    pub files: Vec<FileMatches>,
    pub total: usize,
    pub limited: bool,
}

impl Collector {
    fn stop(&mut self, cancel: &dyn Fn() -> bool) -> bool {
        if self.total >= MAX_MATCHES {
            self.limited = true;
            return true;
        }
        cancel()
    }

    /// Tools group matches by file. Don't build previews for discarded
    /// matches; return false when no further file can be accepted.
    fn push(&mut self, rel: &str, preview: impl FnOnce() -> Match) -> bool {
        let rel = rel.strip_prefix("./").unwrap_or(rel);
        if self.files.last().is_none_or(|f| f.rel != rel) {
            if self.files.len() >= MAX_FILES {
                self.limited = true;
                return false;
            }
            self.files.push(FileMatches { rel: rel.to_string(), path: String::new(), matches: Vec::new() });
        }
        let f = self.files.last_mut().unwrap();
        if f.matches.len() < MAX_PER_FILE {
            f.matches.push(preview());
            self.total += 1;
        } else {
            self.limited = true;
        }
        true
    }
}

// Decode only the fields needed for previews, never a JSON tree of all
// submatches (which include another copy of each matched string).
#[derive(serde::Deserialize)]
struct RgEvent {
    #[serde(rename = "type")]
    kind: String,
    data: RgData,
}

#[derive(serde::Deserialize)]
struct RgData {
    path: Option<RgText>,
    lines: Option<RgText>,
    line_number: Option<u64>,
    #[serde(default, deserialize_with = "rg_ranges")]
    submatches: Vec<(usize, usize)>,
}

fn rg_ranges<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Vec<(usize, usize)>, D::Error> {
    #[derive(serde::Deserialize)]
    struct Span { start: usize, end: usize }
    struct Ranges;
    impl<'de> serde::de::Visitor<'de> for Ranges {
        type Value = Vec<(usize, usize)>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("rg submatches")
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut ranges = Vec::new();
            while ranges.len() < MAX_PREVIEW_CHARS {
                let Some(m) = seq.next_element::<Span>()? else { return Ok(ranges) };
                ranges.push((m.start, m.end));
            }
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(ranges)
        }
    }
    de.deserialize_seq(Ranges)
}

const MAX_RECORD: usize = 2 * 1024 * 1024;

/// `rg --json` output. Ignore a record cut off by the process output cap.
pub fn parse_rg(out: &[u8], c: &mut Collector, cancel: &dyn Fn() -> bool) -> Result<(), String> {
    for line in out.split_inclusive(|&b| b == b'\n') {
        if c.stop(cancel) {
            break;
        }
        if line.len() > MAX_RECORD {
            c.limited = true;
            continue;
        }
        let event: RgEvent = match serde_json::from_slice(line) {
            Ok(event) => event,
            Err(_) if !line.ends_with(b"\n") => { c.limited = true; break }
            Err(e) => return Err(format!("invalid rg output: {e}")),
        };
        if event.kind != "match" {
            continue;
        }
        let d = event.data;
        let path = d.path.ok_or("missing rg path")?.decode();
        let text = d.lines.ok_or("missing rg line")?;
        if !c.push(&path, || make_match(d.line_number.unwrap_or(0), &text.decode(), &d.submatches)) {
            break;
        }
    }
    Ok(())
}

/// `grep -rn --null` output: `path\0line:text`. A path may contain newlines.
pub fn parse_grep(mut out: &[u8], c: &mut Collector, cancel: &dyn Fn() -> bool, find: &dyn Fn(&str) -> Vec<(usize, usize)>) {
    while !out.is_empty() && !c.stop(cancel) {
        let Some(z) = out.iter().position(|&b| b == 0) else { c.limited = true; break };
        let path = String::from_utf8_lossy(&out[..z]);
        out = &out[z + 1..];
        let Some(end) = out.iter().position(|&b| b == b'\n') else { c.limited = true; break };
        let rec = &out[..end];
        out = &out[end + 1..];
        if rec.len() > MAX_RECORD {
            c.limited = true;
            continue;
        }
        let rest = String::from_utf8_lossy(rec);
        let Some((ln, text)) = rest.split_once(':') else { continue };
        let Ok(ln) = ln.parse::<u64>() else { continue };
        if !c.push(&path, || make_match(ln, text, &find(text))) {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn branch_headers() {
        let b = parse_branch_header("## main...origin/main [ahead 1, behind 2]");
        assert_eq!(b.branch.as_deref(), Some("main"));
        assert_eq!(b.upstream.as_deref(), Some("origin/main"));
        assert_eq!((b.ahead, b.behind), (1, 2));
        assert_eq!(parse_branch_header("## master").branch.as_deref(), Some("master"));
        assert_eq!(parse_branch_header("## No commits yet on main").branch.as_deref(), Some("main"));
        assert_eq!(parse_branch_header("## HEAD (no branch)").branch, None);
        assert_eq!(parse_branch_header("## dev...origin/dev [gone]").ahead, 0);
    }

    #[test]
    fn status_records() {
        let (b, c) = parse_status("## master\0R  c d.txt\0b.txt\0 M sub/a.txt\0?? sub/u.txt\0MM x\0UU y\0");
        assert_eq!(b.branch.as_deref(), Some("master"));
        assert_eq!(c.len(), 5);
        assert_eq!((c[0].rel.as_str(), c[0].from.as_deref(), c[0].status), ("c d.txt", Some("b.txt"), 'R'));
        assert!(c[0].staged && !c[0].unstaged);
        assert_eq!((c[1].status, c[1].staged, c[1].unstaged), ('M', false, true));
        assert_eq!((c[2].status, c[2].staged), ('?', false));
        assert!(c[3].staged && c[3].unstaged);
        assert_eq!(c[4].status, 'U');
    }

    #[test]
    fn numstat_records() {
        let n = parse_numstat("0\t0\t\0b.txt\0c d.txt\x001\t0\tsub/a.txt\0-\t-\timg.png\0");
        assert_eq!(n[0], ("c d.txt".into(), Some(0), Some(0)));
        assert_eq!(n[1], ("sub/a.txt".into(), Some(1), Some(0)));
        assert_eq!(n[2], ("img.png".into(), None, None));
    }

    #[test]
    fn log_records() {
        let out = "\0abc\0ab\0Me\x001700000000\0init: a\x1fb\0\nsub/a.txt\0\0def\0de\0You\x001600000000\0old\0\n old/a\n.txt \0";
        let l = parse_log(out);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].subject, "init: a\x1fb");
        assert_eq!(l[0].path.as_deref(), Some("sub/a.txt"));
        assert_eq!(l[1].path.as_deref(), Some(" old/a\n.txt "));
        assert_eq!(l[1].time, 1600000000);
    }

    #[test]
    fn rg_json() {
        let out = r#"{"type":"begin","data":{"path":{"text":"./a.txt"}}}
{"type":"match","data":{"path":{"text":"./a.txt"},"lines":{"text":"héllo world\n"},"line_number":2,"absolute_offset":2,"submatches":[{"match":{"text":"world"},"start":7,"end":12}]}}
{"type":"match","data":{"path":{"bytes":"Yi50eHQ="},"lines":{"text":"x\n"},"line_number":1,"submatches":[]}}"#;
        let mut c = Collector::default();
        parse_rg(out.as_bytes(), &mut c, &|| false).unwrap();
        assert_eq!(c.files.len(), 2);
        assert_eq!(c.files[0].rel, "a.txt");
        assert_eq!(c.files[0].matches[0].text, "héllo world");
        // "héllo " is 6 UTF-16 units although 7 bytes.
        assert_eq!(c.files[0].matches[0].ranges, vec![(6, 11)]);
        assert_eq!(c.files[1].rel, "b.txt");
    }

    #[test]
    fn long_lines_are_clipped_around_the_match() {
        let text = format!("{}needle{}", "a".repeat(1000), "b".repeat(1000));
        let m = make_match(1, &text, &[(1000, 1006)]);
        assert!(m.text.starts_with('…'));
        assert_eq!(m.text.chars().count(), MAX_PREVIEW_CHARS + 1);
        let (s, e) = m.ranges[0];
        let units: Vec<u16> = m.text.encode_utf16().collect();
        assert_eq!(String::from_utf16(&units[s..e]).unwrap(), "needle");
    }

    #[test]
    fn grep_output() {
        let out = b"./src/a.rs\x0012:let needle = 1;\nb.rs\x003:needle\n";
        let mut c = Collector::default();
        parse_grep(out, &mut c, &|| false, &|t| t.find("needle").map(|i| vec![(i, i + 6)]).unwrap_or_default());
        assert_eq!(c.files[0].rel, "src/a.rs");
        assert_eq!(c.files[0].matches[0].line, 12);
        assert_eq!(c.files[0].matches[0].ranges, vec![(4, 10)]);
        assert_eq!(c.total, 2);
    }

    #[test]
    fn collector_limits() {
        let mut c = Collector::default();
        for i in 0..(MAX_PER_FILE + 5) {
            c.push("a", || make_match(i as u64, "x", &[]));
        }
        assert_eq!(c.files[0].matches.len(), MAX_PER_FILE);
        assert!(c.limited);
    }

    #[test]
    fn stop_work_at_global_limits_and_cancellation() {
        let mut c = Collector::default();
        for i in 0..MAX_MATCHES {
            c.push(&(i / MAX_PER_FILE).to_string(), || make_match(1, "x", &[]));
        }
        parse_rg(b"invalid json\n", &mut c, &|| false).unwrap();
        assert!(c.limited);

        let mut c = Collector::default();
        let input: String = (0..=MAX_FILES).map(|n| format!("{n}\x001:{n}\n")).collect();
        parse_grep(input.as_bytes(), &mut c, &|| false, &|text| {
            assert!(text.parse::<usize>().unwrap() < MAX_FILES);
            vec![]
        });
        assert!(c.limited);
        assert_eq!(c.total, MAX_FILES);

        let mut c = Collector::default();
        let cancelled = std::cell::Cell::new(false);
        parse_grep(input.as_bytes(), &mut c, &|| cancelled.get(), &|_| {
            cancelled.set(true);
            vec![]
        });
        parse_rg(b"invalid json\n", &mut c, &|| cancelled.get()).unwrap();
        assert_eq!(c.total, 1);
    }

    #[test]
    fn bounded_search_previews() {
        let mut c = Collector::default();
        let out = format!("a\x001:{}\n", "x".repeat(MAX_RECORD));
        parse_grep(out.as_bytes(), &mut c, &|| false, &|_| panic!("oversize record reached matcher"));
        assert!(c.limited);
        assert_eq!(c.total, 0);

        let spans = vec![serde_json::json!({"start": 0, "end": 1}); MAX_PREVIEW_CHARS * 2];
        let data: RgData = serde_json::from_value(serde_json::json!({"submatches": spans})).unwrap();
        assert_eq!(data.submatches.len(), MAX_PREVIEW_CHARS);
    }

    #[test]
    fn search_discards_incomplete_records() {
        let mut c = Collector::default();
        parse_grep(b"a\nb\x001:ok\nx\x002:cut", &mut c, &|| false, &|_| vec![]);
        assert!(c.limited);
        assert_eq!(c.total, 1);
        assert_eq!(c.files[0].rel, "a\nb");
        let mut c = Collector::default();
        parse_rg(b"{\"type\":", &mut c, &|| false).unwrap();
        assert!(c.limited);
        assert_eq!(c.total, 0);
    }
}
