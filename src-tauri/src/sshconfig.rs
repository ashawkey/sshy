//! Minimal ~/.ssh/config reader: enough to list concrete host aliases for the
//! sidebar. Actual connection semantics are left to the system `ssh` binary.

use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

#[derive(Debug, Clone, Serialize, Default)]
pub struct HostEntry {
    pub name: String,
    pub hostname: Option<String>,
    pub user: Option<String>,
    pub port: Option<String>,
    pub proxy_jump: Option<String>,
}

pub fn ssh_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".ssh"))
}

pub fn config_path() -> Option<PathBuf> {
    ssh_dir().map(|d| d.join("config"))
}

const MAX_VISITS: usize = 2048;
const MAX_LINES: usize = 200_000;
const MAX_CONFIG_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct Parser {
    order: Vec<String>,
    hosts: HashMap<String, HostEntry>,
    stack: HashSet<PathBuf>,
    files: HashMap<PathBuf, Rc<str>>,
    visits: usize,
    lines: usize,
    bytes: usize,
}

/// Split a config line into (keyword, args). Handles `Key Value` and `Key=Value`.
fn split_line(line: &str) -> Option<(String, String)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let idx = line.find(|c: char| c.is_whitespace() || c == '=')?;
    let key = line[..idx].to_ascii_lowercase();
    let rest = line[idx..].trim_start_matches(|c: char| c.is_whitespace() || c == '=');
    Some((key, rest.trim().to_string()))
}

fn unquote(s: &str) -> String {
    s.trim_matches('"').to_string()
}

fn expand_include(arg: &str, base: &Path, limit: usize) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in shlex::split(arg).unwrap_or_default().into_iter().take(limit) {
        if out.len() >= limit {
            break;
        }
        let p = if let Some(rest) = raw.strip_prefix("~/") {
            match dirs::home_dir() {
                Some(h) => h.join(rest),
                None => continue,
            }
        } else {
            let p = PathBuf::from(&raw);
            if p.is_absolute() {
                p
            } else {
                base.join(p)
            }
        };
        let pattern = p.to_string_lossy().to_string();
        match glob::glob(&pattern) {
            Ok(paths) => {
                let mut v: Vec<PathBuf> = paths.take(limit - out.len()).flatten().collect();
                v.sort();
                out.extend(v);
            }
            Err(_) => out.push(p),
        }
    }
    out
}

impl Parser {
    fn parse_file(&mut self, path: &Path, inherited: &[String]) {
        if self.stack.len() > 16 || self.visits >= MAX_VISITS || self.lines >= MAX_LINES {
            return;
        }
        self.visits += 1;
        let Ok(path) = path.canonicalize() else { return };
        if self.stack.contains(&path) {
            return;
        }
        let text = match self.files.get(&path) {
            Some(text) => text.clone(),
            None => {
                let Ok(file) = std::fs::File::open(&path) else { return };
                let mut text = String::new();
                let remaining = MAX_CONFIG_BYTES - self.bytes;
                let read = file.take(remaining as u64 + 1).read_to_string(&mut text);
                if read.is_err() || text.len() > remaining {
                    return;
                }
                let text = Rc::<str>::from(text);
                self.files.insert(path.clone(), text.clone());
                text
            }
        };
        // Charge cached visits too: re-parsing the same long lines is work.
        if text.len() > MAX_CONFIG_BYTES - self.bytes {
            return;
        }
        self.bytes += text.len();
        self.stack.insert(path.clone());
        let base = ssh_dir().unwrap_or_else(|| PathBuf::from("."));
        // Includes inherit the enclosing block, but a Host/Match inside an
        // include must not replace the caller's context on return.
        let mut current = inherited.to_vec();
        for line in text.lines() {
            if self.lines >= MAX_LINES {
                break;
            }
            self.lines += 1;
            let Some((key, args)) = split_line(line) else {
                continue;
            };
            match key.as_str() {
                "host" => {
                    current.clear();
                    for pat in shlex::split(&args).unwrap_or_default() {
                        if pat.contains(['*', '?', '!']) {
                            continue;
                        }
                        if !self.hosts.contains_key(&pat) {
                            self.order.push(pat.clone());
                            self.hosts.insert(
                                pat.clone(),
                                HostEntry {
                                    name: pat.clone(),
                                    ..Default::default()
                                },
                            );
                        }
                        current.push(pat);
                    }
                }
                "match" => current.clear(),
                "include" if self.visits < MAX_VISITS => {
                    for p in expand_include(&args, &base, MAX_VISITS - self.visits) {
                        self.parse_file(&p, &current);
                    }
                }
                "hostname" | "user" | "port" | "proxyjump" => {
                    let v = unquote(&args);
                    for name in &current {
                        if let Some(h) = self.hosts.get_mut(name) {
                            // ssh semantics: first obtained value wins.
                            let slot = match key.as_str() {
                                "hostname" => &mut h.hostname,
                                "user" => &mut h.user,
                                "port" => &mut h.port,
                                _ => &mut h.proxy_jump,
                            };
                            if slot.is_none() {
                                *slot = Some(v.clone());
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        self.stack.remove(&path);
    }
}

pub fn list_hosts() -> Vec<HostEntry> {
    let mut p = Parser::default();
    if let Some(path) = config_path() {
        p.parse_file(&path, &[]);
    }
    p.order
        .into_iter()
        .filter_map(|n| p.hosts.remove(&n))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recursive_includes_preserve_host_context_and_bound_work() {
        let dir = std::env::temp_dir().join(format!("sshy-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let root = dir.join("config");
        let options = dir.join("options");
        let include = |p: &Path| format!("Include \"{}\"", p.to_string_lossy().replace('\\', "/"));
        let shared = include(&options);
        let config = format!("Host a\nUser first\n{shared}\nPort 11\nHost b\n{shared}\nPort 22");
        std::fs::write(&root, config).unwrap();
        std::fs::write(&options, format!("{}\nUser second\nHost other", include(&root))).unwrap();
        let mut p = Parser::default();
        p.parse_file(&root, &[]);
        assert_eq!(p.visits, 5);
        assert_eq!(p.files.len(), 2);
        assert_eq!(p.hosts["a"].user.as_deref(), Some("first"));
        assert_eq!(p.hosts["b"].user.as_deref(), Some("second"));
        assert_eq!(p.hosts["a"].port.as_deref(), Some("11"));
        assert_eq!(p.hosts["b"].port.as_deref(), Some("22"));
        assert_eq!(p.hosts["other"].port, None);
        p.visits = MAX_VISITS - 1;
        p.parse_file(&root, &[]);
        assert_eq!(p.visits, MAX_VISITS);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn splits_lines() {
        assert_eq!(
            split_line("  HostName = 1.2.3.4"),
            Some(("hostname".into(), "1.2.3.4".into()))
        );
        assert_eq!(
            split_line("User\tbob"),
            Some(("user".into(), "bob".into()))
        );
        assert_eq!(split_line("# comment"), None);
    }
}
