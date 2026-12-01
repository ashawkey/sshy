//! Minimal ~/.ssh/config reader: enough to list concrete host aliases for the
//! sidebar. Actual connection semantics are left to the system `ssh` binary.

use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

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

struct Parser {
    order: Vec<String>,
    hosts: HashMap<String, HostEntry>,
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

fn expand_include(arg: &str, base: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for raw in shlex::split(arg).unwrap_or_default() {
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
                let mut v: Vec<PathBuf> = paths.flatten().collect();
                v.sort();
                out.extend(v);
            }
            Err(_) => out.push(p),
        }
    }
    out
}

impl Parser {
    fn parse_file(&mut self, path: &Path, depth: usize) {
        if depth > 16 {
            return;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let base = ssh_dir().unwrap_or_else(|| PathBuf::from("."));
        // Names the current `Host` block applies to (empty inside `Match`).
        let mut current: Vec<String> = Vec::new();
        for line in text.lines() {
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
                "include" => {
                    for p in expand_include(&args, &base) {
                        self.parse_file(&p, depth + 1);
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
    }
}

pub fn list_hosts() -> Vec<HostEntry> {
    let mut p = Parser {
        order: Vec::new(),
        hosts: HashMap::new(),
    };
    if let Some(path) = config_path() {
        p.parse_file(&path, 0);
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
