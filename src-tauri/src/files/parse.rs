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

/// `git log --name-only --format=%x1e%H%x1f%h%x1f%an%x1f%at%x1f%s`.
pub fn parse_log(out: &str) -> Vec<Commit> {
    out.split('\x1e')
        .filter(|r| !r.trim().is_empty())
        .filter_map(|rec| {
            let (head, names) = rec.split_once('\n').unwrap_or((rec, ""));
            let f: Vec<&str> = head.splitn(5, '\x1f').collect();
            if f.len() < 5 {
                return None;
            }
            Some(Commit {
                hash: f[0].into(),
                short: f[1].into(),
                author: f[2].into(),
                time: f[3].parse().unwrap_or(0),
                subject: f[4].into(),
                path: names.lines().map(str::trim).rfind(|l| !l.is_empty()).map(str::to_string),
            })
        })
        .collect()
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
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let first = byte_ranges.first().map(|r| r.0).unwrap_or(0);
    let (mut start_b, mut end_b) = (0, text.len());
    let mut prefix = "";
    if chars.len() > MAX_PREVIEW_CHARS {
        let first_ci = chars.iter().position(|&(b, _)| b >= first).unwrap_or(0);
        let start_ci = first_ci.saturating_sub(40);
        let end_ci = (start_ci + MAX_PREVIEW_CHARS).min(chars.len());
        start_b = chars[start_ci].0;
        end_b = if end_ci < chars.len() { chars[end_ci].0 } else { text.len() };
        if start_ci > 0 {
            prefix = "…";
        }
    }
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

fn json_text(v: &serde_json::Value) -> Option<String> {
    if let Some(t) = v.get("text").and_then(|t| t.as_str()) {
        return Some(t.to_string());
    }
    // Non-UTF-8 data comes base64-encoded; show it lossily.
    let b = v.get("bytes")?.as_str()?;
    Some(String::from_utf8_lossy(&base64_decode(b)).into_owned())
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
    pub fn push(&mut self, rel: &str, m: Match) {
        if self.total >= MAX_MATCHES {
            self.limited = true;
            return;
        }
        let rel = rel.strip_prefix("./").unwrap_or(rel);
        if self.files.last().is_none_or(|f| f.rel != rel) {
            if self.files.len() >= MAX_FILES {
                self.limited = true;
                return;
            }
            self.files.push(FileMatches { rel: rel.to_string(), path: String::new(), matches: Vec::new() });
        }
        let f = self.files.last_mut().unwrap();
        if f.matches.len() < MAX_PER_FILE {
            f.matches.push(m);
            self.total += 1;
        }
    }
}

/// `rg --json` output.
pub fn parse_rg(out: &str, c: &mut Collector) {
    for line in out.lines() {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if v.get("type").and_then(|t| t.as_str()) != Some("match") {
            continue;
        }
        let d = &v["data"];
        let (Some(path), Some(text)) = (json_text(&d["path"]), json_text(&d["lines"])) else { continue };
        let ln = d["line_number"].as_u64().unwrap_or(0);
        let ranges: Vec<(usize, usize)> = d["submatches"]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|m| Some((m["start"].as_u64()? as usize, m["end"].as_u64()? as usize)))
                    .collect()
            })
            .unwrap_or_default();
        c.push(&path, make_match(ln, &text, &ranges));
    }
}

/// `grep -rn --null` output: `path\0line:text`. Ranges come from `find`.
pub fn parse_grep(out: &[u8], c: &mut Collector, find: &dyn Fn(&str) -> Vec<(usize, usize)>) {
    for rec in out.split(|&b| b == b'\n') {
        let Some(z) = rec.iter().position(|&b| b == 0) else { continue };
        let path = String::from_utf8_lossy(&rec[..z]);
        let rest = String::from_utf8_lossy(&rec[z + 1..]);
        let Some((ln, text)) = rest.split_once(':') else { continue };
        let Ok(ln) = ln.parse::<u64>() else { continue };
        c.push(&path, make_match(ln, text, &find(text)));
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
        let out = "\x1eabc\x1fab\x1fMe\x1f1700000000\x1finit: a\x1fb\n\nsub/a.txt\n\x1edef\x1fde\x1fYou\x1f1600000000\x1fold\n\nold/a.txt\n";
        let l = parse_log(out);
        assert_eq!(l.len(), 2);
        assert_eq!(l[0].subject, "init: a\x1fb");
        assert_eq!(l[0].path.as_deref(), Some("sub/a.txt"));
        assert_eq!(l[1].path.as_deref(), Some("old/a.txt"));
        assert_eq!(l[1].time, 1600000000);
    }

    #[test]
    fn rg_json() {
        let out = r#"{"type":"begin","data":{"path":{"text":"./a.txt"}}}
{"type":"match","data":{"path":{"text":"./a.txt"},"lines":{"text":"héllo world\n"},"line_number":2,"absolute_offset":2,"submatches":[{"match":{"text":"world"},"start":7,"end":12}]}}
{"type":"match","data":{"path":{"bytes":"Yi50eHQ="},"lines":{"text":"x\n"},"line_number":1,"submatches":[]}}"#;
        let mut c = Collector::default();
        parse_rg(out, &mut c);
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
        parse_grep(out, &mut c, &|t| t.find("needle").map(|i| vec![(i, i + 6)]).unwrap_or_default());
        assert_eq!(c.files[0].rel, "src/a.rs");
        assert_eq!(c.files[0].matches[0].line, 12);
        assert_eq!(c.files[0].matches[0].ranges, vec![(4, 10)]);
        assert_eq!(c.total, 2);
    }

    #[test]
    fn collector_limits() {
        let mut c = Collector::default();
        for i in 0..(MAX_PER_FILE + 5) {
            c.push("a", make_match(i as u64, "x", &[]));
        }
        assert_eq!(c.files[0].matches.len(), MAX_PER_FILE);
    }
}
