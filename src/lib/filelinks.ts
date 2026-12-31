/**
 * Terminal file link detection, resolution and stat caching.
 *
 * Pure module (no DOM or Tauri imports) so every parsing / resolution / caching
 * rule is directly unit-testable.
 */
import type { FileStat } from "./api";

const isWindowsPath = (p: string) => /^[A-Za-z]:([\\/]|$)/.test(p) || p.startsWith("\\\\");

export type TerminalLink =
  | { kind: "web"; url: string }
  | { kind: "file"; path: string; line?: number };

export interface FileCandidate {
  /** 0-based start index in the input line (inclusive). */
  start: number;
  /** 0-based end index in the input line (exclusive). */
  end: number;
  /** Matched slice of the input line. */
  text: string;
  /** Raw file path without line/column suffixes. */
  rawPath: string;
  /** 1-based line number if present. */
  line?: number;
}

/** Well-known extensionless filenames allowed as bare (no-slash) candidates. */
const KNOWN_BARE_NAMES = new Set([
  "Makefile",
  "GNUmakefile",
  "Dockerfile",
  "Containerfile",
  "Jenkinsfile",
  "Vagrantfile",
  "Gemfile",
  "Rakefile",
  "Justfile",
  "Brewfile",
  "Procfile",
  "Taskfile",
  "LICENSE",
  "LICENCE",
  "README",
  "CHANGELOG",
  "AUTHORS",
  "NOTICE",
  "COPYING",
  "TODO",
  "Kconfig",
  "BUILD",
  "WORKSPACE",
]);

/**
 * Parse a `file://` URI (from an OSC 8 hyperlink or plain text) into a host
 * file path and optional 1-based line number, or null if invalid / non-file.
 *
 * The authority (`file://<host>/path`) is accepted and ignored: on ssh hosts,
 * tools like `ls --hyperlink` embed the remote machine's hostname, which still
 * refers to the file on that terminal's host.
 */
export function parseFileUri(uri: string): { path: string; line?: number } | null {
  const m = /^file:\/\/[^/]*(\/[^\s#?]*)(?:\?[^#\s]*)?(?:#([^\s]*))?$/i.exec(uri.trim());
  if (!m) return null;
  let path: string;
  try {
    path = decodeURIComponent(m[1]);
  } catch {
    return null;
  }
  let line: number | undefined;
  if (m[2]) {
    const lm = /^L?(\d+)(?:[C:-].*)?$/i.exec(m[2]);
    if (lm) {
      const n = Number(lm[1]);
      if (n > 0) line = n;
    }
  }
  // Windows file URI: /C:/Users/me/foo.ts -> C:\Users\me\foo.ts
  if (/^\/[A-Za-z]:(?:\/|$)/.test(path)) {
    path = path.slice(1).replace(/\//g, "\\");
  }
  if (line === undefined) {
    const stripped = stripColonLine(path);
    if (stripped) {
      path = stripped.path;
      line = stripped.line;
    }
  }
  path = normalizePath(path);
  if (!path || isRootOnly(path)) return null;
  return line ? { path, line } : { path };
}

function stripColonLine(s: string): { path: string; line: number } | null {
  const m = /:(\d+)(?::\d+)?$/.exec(s);
  if (!m) return null;
  const base = s.slice(0, m.index);
  // Don't split a Windows drive letter ("C:").
  if (!base || /^[A-Za-z]$/.test(base)) return null;
  const n = Number(m[1]);
  return n > 0 ? { path: base, line: n } : null;
}

function isRootOnly(p: string): boolean {
  return p === "/" || p === "~" || p === "." || p === ".." || /^[A-Za-z]:[\\/]?$/.test(p);
}

/** Lexically collapse `.`, `..` and duplicate separators. */
export function normalizePath(p: string): string {
  if (!p) return p;
  if (isWindowsPath(p)) return normalizeWindows(p);
  if (p === "~") return "~";
  if (p.startsWith("~/") || p.startsWith("~\\")) {
    const rest = p.startsWith("~\\") ? p.slice(2).replace(/\\/g, "/") : p.slice(2);
    const parts: string[] = [];
    let escaped = false;
    for (const seg of rest.split("/")) {
      if (!seg || seg === ".") continue;
      if (seg === "..") {
        if (parts.length > 0 && parts[parts.length - 1] !== "..") {
          parts.pop();
        } else {
          // Goes above ~: keep `..` so the backend collapses it after expanding ~.
          parts.push("..");
          escaped = true;
        }
      } else {
        parts.push(seg);
      }
    }
    if (!parts.length && !escaped) return "~";
    return "~/" + parts.join("/");
  }
  const abs = p.startsWith("/");
  const parts: string[] = [];
  for (const seg of p.split("/")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (parts.length > 0 && parts[parts.length - 1] !== "..") {
        parts.pop();
      } else if (!abs) {
        parts.push("..");
      }
    } else {
      parts.push(seg);
    }
  }
  if (abs) return "/" + parts.join("/");
  return parts.length ? parts.join("/") : ".";
}

function normalizeWindows(p: string): string {
  const s = p.replace(/\//g, "\\");
  let prefix = "";
  let rest = s;
  const drive = /^([A-Za-z]:)(\\?)/.exec(s);
  if (drive) {
    prefix = drive[1] + "\\";
    rest = s.slice(drive[0].length);
  } else if (s.startsWith("\\\\")) {
    const unc = /^(\\\\[^\\]+\\[^\\]+)(\\?)/.exec(s);
    if (!unc) return s;
    prefix = unc[1] + "\\";
    rest = s.slice(unc[0].length);
  }
  const parts: string[] = [];
  for (const seg of rest.split("\\")) {
    if (!seg || seg === ".") continue;
    if (seg === "..") {
      if (parts.length > 0) parts.pop();
    } else {
      parts.push(seg);
    }
  }
  return prefix + parts.join("\\");
}

/**
 * Resolve a candidate's raw path against the terminal's working directory and
 * (optional) home directory. Returns 0, 1 or 2 normalized paths to probe:
 *   - absolute / `~` paths work even without `workdir`;
 *   - relative paths require `workdir`;
 *   - git-diff `a/...` / `b/...` paths also include a stripped fallback.
 */
export function resolveFileCandidates(rawPath: string, workdir: string | null, home: string | null): string[] {
  if (!rawPath || isRootOnly(rawPath)) return [];
  const expandHome = (p: string): string => {
    if (!home) return p;
    if (p === "~") return home;
    if (p.startsWith("~/") || p.startsWith("~\\")) {
      const sep = isWindowsPath(home) ? "\\" : "/";
      const base = home.endsWith("/") || home.endsWith(sep) ? home : home + sep;
      return base + p.slice(2);
    }
    return p;
  };

  const resolveOne = (rp: string): string | null => {
    let joined: string;
    if (rp.startsWith("/") || isWindowsPath(rp)) {
      joined = rp;
    } else if (rp === "~" || rp.startsWith("~/") || rp.startsWith("~\\")) {
      joined = expandHome(rp);
    } else {
      if (!workdir) return null;
      const base = expandHome(workdir);
      const sep = isWindowsPath(base) ? "\\" : "/";
      const cleanBase = base.endsWith("/") || base.endsWith(sep) ? base : base + sep;
      joined = cleanBase + rp;
    }
    const norm = normalizePath(joined);
    return !norm || isRootOnly(norm) ? null : norm;
  };

  const out: string[] = [];
  const primary = resolveOne(rawPath);
  if (primary) out.push(primary);

  // `git diff` prefixes paths with `a/` and `b/`.
  const gitDiff = /^[ab]\/(.+)$/.exec(rawPath);
  if (gitDiff && workdir) {
    const alt = resolveOne(gitDiff[1]);
    if (alt && alt !== primary) out.push(alt);
  }
  return out;
}

// --------------------------------------------------------- line scanning

const URL_RE = /[A-Za-z][A-Za-z0-9+.-]*:\/\/[^\s"'`<>()[\]{}]+/g;
const QUOTED_RE = /(["'])([^"'\r\n]{1,260})\1/g;

/** Check whether a raw path looks plausible enough to probe with `stat`. */
function isPlausiblePath(raw: string, windows: boolean, afterChar: string): boolean {
  if (!raw || raw.length > 512 || isRootOnly(raw)) return false;
  if (raw.includes("://")) return false;
  // Reject obvious control chars or shell metacharacters.
  if (/[\x00-\x1f*?<>|]/.test(raw)) return false;

  const hasSep = raw.includes("/") || (windows && raw.includes("\\")) || isWindowsPath(raw);
  if (hasSep) {
    // Must contain at least one non-separator, non-dot character.
    if (!/[^/\\.]/.test(raw)) return false;
    // Reject pure numeric ratios / dates like "1/10", "100/100", "2026/12/09".
    if (/^\d+(?:\/\d+)+$/.test(raw)) return false;
    // Reject trailing slash (explicit directory).
    if (raw.endsWith("/") || (windows && raw.endsWith("\\"))) return false;
    return true;
  }

  // Bare filename (no separator): must not be a method call like `loss.item()`.
  if (afterChar === "(") return false;
  // Reject bare email-like or user@host tokens.
  if (raw.includes("@")) return false;
  // Known extensionless files (Makefile, Dockerfile, LICENSE, …).
  if (KNOWN_BARE_NAMES.has(raw)) return true;
  // Dotfiles (`.env`, `.gitignore`, `.eslintrc.json`).
  if (/^\.[A-Za-z0-9][A-Za-z0-9._-]*$/.test(raw)) return true;
  // Reject pure numbers, decimals, scientific notation (`1.2e-4`), IPv4 (`10.20.1.11`), versions (`v1.2.3`).
  if (/^[+-]?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?$/.test(raw)) return false;
  if (/^v?\d+(?:\.\d+)+$/.test(raw)) return false;
  // Require `name.ext` where `ext` is 1–12 alphanumeric chars with at least one letter.
  const dot = raw.lastIndexOf(".");
  if (dot <= 0 || dot >= raw.length - 1) return false;
  const ext = raw.slice(dot + 1);
  if (ext.length > 12 || !/^[A-Za-z0-9_-]+$/.test(ext) || !/[A-Za-z]/.test(ext)) return false;
  // Common Latin abbreviations (`e.g.`, `i.e.`) have a trailing dot already stripped,
  // and single-char stem + single-char ext (`e.g`, `i.e`) is almost never a file.
  if (dot === 1 && ext.length === 1) return false;
  return true;
}

/**
 * Trim trailing punctuation and split an optional line/column suffix from a
 * candidate slice starting at `baseStart` in `line`.
 */
function parseToken(
  line: string,
  baseStart: number,
  rawToken: string,
  windows: boolean,
  quoted: boolean,
): FileCandidate | null {
  let start = baseStart;
  let text = rawToken;

  if (!quoted) {
    // Strip leading wrappers like `(`, `[`, `{`, `'`, `"`.
    while (text.length > 0 && /^[\(\[\{'\"`<>]/.test(text)) {
      text = text.slice(1);
      start++;
    }
    // Strip trailing punctuation (keep `)` only if it closes `(line[,col])`).
    while (text.length > 0) {
      const last = text[text.length - 1];
      if (last === "." || last === "," || last === ";" || last === "!" || last === "?" || last === "'" || last === '"' || last === "`" || last === ">" || last === "]" || last === "}") {
        text = text.slice(0, -1);
      } else if (last === ":" && !/:\d+$/.test(text)) {
        text = text.slice(0, -1);
      } else if (last === ")" && !/\(\d+(?:,\s*\d+)?\)$/.test(text)) {
        text = text.slice(0, -1);
      } else {
        break;
      }
    }
  }

  if (!text) return null;

  // Handle grep/compiler `file.py:14:code_without_space` by trimming at the
  // second/third colon when what follows is not a column number.
  if (!quoted) {
    const grepStyle = /^(.+?):(\d+)(?::(\d+))?:[^\d]/.exec(text);
    if (grepStyle && !/^[A-Za-z]$/.test(grepStyle[1])) {
      const keepLen = grepStyle[1].length + 1 + grepStyle[2].length + (grepStyle[3] ? 1 + grepStyle[3].length : 0);
      text = text.slice(0, keepLen);
    }
  }

  let rawPath = text;
  let lineNum: number | undefined;

  // 1. `path#L42` / `path#L42C10` / `path#L42-L50`
  const hashM = /#L(\d+)(?:C\d+|-L\d+)?$/i.exec(rawPath);
  if (hashM) {
    const n = Number(hashM[1]);
    if (n > 0) {
      rawPath = rawPath.slice(0, hashM.index);
      lineNum = n;
    }
  }

  // 2. `path(42)` or `path(42,10)` or `path(42, 10)`
  if (lineNum === undefined) {
    const parenM = /\((\d+)(?:,\s*\d+)?\)$/.exec(rawPath);
    if (parenM && parenM.index > 0) {
      const n = Number(parenM[1]);
      if (n > 0) {
        rawPath = rawPath.slice(0, parenM.index);
        lineNum = n;
      }
    }
  }

  // 3. `path:42` or `path:42:10`
  if (lineNum === undefined) {
    const col = stripColonLine(rawPath);
    if (col) {
      rawPath = col.path;
      lineNum = col.line;
    }
  }

  // Strip a trailing `:` left on `rawPath` (e.g. `README.md:`).
  if (rawPath.endsWith(":") && !/^[A-Za-z]:$/.test(rawPath)) {
    rawPath = rawPath.slice(0, -1);
    text = text.slice(0, -1);
  }

  const end = start + text.length;
  const afterChar = line[end] ?? "";

  // 4. Python traceback / compiler `, line 42` right after the path (or closing quote).
  if (lineNum === undefined) {
    const afterQuote = quoted ? end + 1 : end;
    const pyLine = /^,\s*line\s+(\d+)\b/i.exec(line.slice(afterQuote));
    if (pyLine) {
      const n = Number(pyLine[1]);
      if (n > 0) lineNum = n;
    }
  }

  // Reject tokens preceded by `user@` (e.g. `foo@example.com` or `dev@gpu-node-01`).
  if (!quoted && start > 0 && line[start - 1] === "@") return null;

  if (!isPlausiblePath(rawPath, windows, quoted ? "" : afterChar)) return null;

  return { start, end, text, rawPath, ...(lineNum ? { line: lineNum } : {}) };
}

/**
 * Find plausible file-path candidates in a single logical terminal line.
 * Candidates are non-overlapping and sorted by `start`.
 */
export function findFileCandidates(line: string, windows = false): FileCandidate[] {
  if (!line || line.length > 4096) return [];

  // Track occupied character spans so URLs and quoted paths aren't re-parsed.
  const occupied: [number, number][] = [];
  const overlaps = (s: number, e: number) => occupied.some(([a, b]) => s < b && e > a);
  const candidates: FileCandidate[] = [];

  // 1. Scan URLs: skip http(s)/ftp/etc. (handled by WebLinksAddon), but accept
  //    plain-text `file://` URLs directly as file candidates!
  URL_RE.lastIndex = 0;
  let um: RegExpExecArray | null;
  while ((um = URL_RE.exec(line))) {
    let urlText = um[0];
    while (urlText.length > 0 && /[.,;:!?]$/.test(urlText)) urlText = urlText.slice(0, -1);
    const s = um.index;
    const e = s + urlText.length;
    occupied.push([s, e]);
    if (/^file:\/\//i.test(urlText)) {
      const parsed = parseFileUri(urlText);
      if (parsed) {
        candidates.push({
          start: s,
          end: e,
          text: urlText,
          rawPath: parsed.path,
          ...(parsed.line ? { line: parsed.line } : {}),
        });
      }
    }
  }

  // 2. Scan quoted strings (allows spaces in file paths, e.g. Python tracebacks).
  QUOTED_RE.lastIndex = 0;
  let qm: RegExpExecArray | null;
  while ((qm = QUOTED_RE.exec(line))) {
    const inner = qm[2];
    const innerStart = qm.index + 1;
    const innerEnd = innerStart + inner.length;
    if (overlaps(qm.index, qm.index + qm[0].length)) continue;
    // Only claim quoted strings that look like paths (don't swallow multi-word prose).
    if ((inner.match(/\s+/g)?.length ?? 0) > 6) continue;
    const cand = parseToken(line, innerStart, inner, windows, true);
    if (cand) {
      occupied.push([innerStart, innerEnd]);
      candidates.push(cand);
    }
  }

  // 3. Scan unquoted tokens split by whitespace and structural delimiters.
  //    Match `(path)` wrappers and `path(line[, col])` suffixes intact while
  //    letting `fn(arg.py)` split `fn` (method call) from `(arg.py)`.
  const TOKEN_RE = /(?:\([^()\s]+\)|[^\s"'`<>|()[\]{};,]+(?:\(\d+(?:,\s*\d+)?\))?)/g;
  let tm: RegExpExecArray | null;
  while ((tm = TOKEN_RE.exec(line))) {
    const raw = tm[0];
    const tStart = tm.index;
    const tEnd = tStart + raw.length;
    if (overlaps(tStart, tEnd)) continue;

    // Split `key=value` (e.g. `--config=configs/base.yaml`, `FILE=/etc/hosts`)
    // and `prefix:~/path` or `prefix:/abs/path` (not Windows `C:\...`).
    const unwrapped = raw.startsWith("(") && raw.endsWith(")") ? raw.slice(1, -1) : raw;
    const unwrapOff = raw.startsWith("(") && raw.endsWith(")") ? 1 : 0;
    let sliceOff = unwrapOff;
    let sliceVal = unwrapped;
    const eq = unwrapped.indexOf("=");
    if (eq >= 0 && eq < unwrapped.length - 1) {
      sliceOff += eq + 1;
      sliceVal = unwrapped.slice(eq + 1);
    } else {
      const hostColon = /^[^/\\]+:([~/].+)$/.exec(unwrapped);
      if (hostColon && !isWindowsPath(unwrapped)) {
        sliceOff += unwrapped.length - hostColon[1].length;
        sliceVal = hostColon[1];
      }
    }

    const cand = parseToken(line, tStart + sliceOff, sliceVal, windows, false);
    if (cand && !overlaps(cand.start, cand.end)) {
      occupied.push([cand.start, cand.end]);
      candidates.push(cand);
    }
  }

  candidates.sort((a, b) => a.start - b.start);
  return candidates;
}

// ------------------------------------------------------------ stat cache

const STAT_BATCH = 64; // files_stat_many limit

type StatResult = FileStat | null | undefined;
type StatWaiter = (stat: StatResult) => void;

interface CacheEntry {
  stat: FileStat | null;
  at: number;
}

/**
 * Per-host TTL cache + in-flight batching + connection-error backoff for
 * terminal hover path checks.
 */
export class FileStatCache {
  private entries = new Map<string, CacheEntry>();
  // Includes the active batch. Replacing this map starts a new cache epoch.
  private pending = new Map<string, StatWaiter[]>();
  private failedAt = -Infinity;
  private readonly statMany: (paths: string[]) => Promise<(FileStat | null)[]>;
  private readonly ttl: number;
  private readonly errorBackoff: number;
  private readonly maxEntries: number;
  private readonly now: () => number;

  constructor(
    statMany: (paths: string[]) => Promise<(FileStat | null)[]>,
    ttl = 10_000,
    errorBackoff = 30_000,
    maxEntries = 1000,
    now: () => number = () => Date.now(),
  ) {
    this.statMany = statMany;
    this.ttl = ttl;
    this.errorBackoff = errorBackoff;
    this.maxEntries = maxEntries;
    this.now = now;
  }

  isBackedOff(): boolean {
    return this.now() - this.failedAt < this.errorBackoff;
  }

  /** Synchronous cache lookup: `undefined` means not cached or expired. */
  peek(path: string): FileStat | null | undefined {
    const hit = this.entries.get(path);
    if (!hit) return undefined;
    if (this.now() - hit.at >= this.ttl) {
      this.entries.delete(path);
      return undefined;
    }
    return hit.stat;
  }

  /**
   * Resolve a list of paths (deduplicated). Returns `null` if the host is
   * currently unreachable / in error backoff.
   */
  async resolve(paths: string[]): Promise<(FileStat | null)[] | null> {
    if (!paths.length) return [];
    const pending = this.pending;
    const idle = !pending.size;
    const results = paths.map((path) => {
      const cached = this.peek(path);
      if (cached !== undefined || this.isBackedOff()) return cached;
      return new Promise<StatResult>((resolve) => {
        const waiters = pending.get(path);
        if (waiters) waiters.push(resolve);
        else pending.set(path, [resolve]);
      });
    });
    if (idle && pending.size) void this.drain(pending);
    const stats = await Promise.all(results);
    return pending === this.pending && stats.every((s) => s !== undefined) ? stats : null;
  }

  /** One connection attempt at a time. A failure also settles all queued hovers. */
  private async drain(pending: Map<string, StatWaiter[]>) {
    while (pending.size) {
      const batch: string[] = [];
      for (const path of pending.keys()) {
        batch.push(path);
        if (batch.length === STAT_BATCH) break;
      }
      let stats: (FileStat | null)[];
      try {
        stats = await this.statMany(batch);
        if (stats.length !== batch.length) throw new Error("Incomplete stat batch");
      } catch {
        if (pending !== this.pending) return;
        this.failedAt = this.now();
        this.cancelPending();
        return;
      }
      if (pending !== this.pending) return;
      const at = this.now();
      for (let i = 0; i < batch.length; i++) {
        const path = batch[i];
        this.put(path, stats[i], at);
        for (const resolve of pending.get(path)!) resolve(stats[i]);
        pending.delete(path);
      }
    }
  }

  private cancelPending() {
    for (const waiters of this.pending.values()) {
      for (const resolve of waiters) resolve(undefined);
    }
    this.pending.clear();
  }

  private put(path: string, stat: FileStat | null, at: number) {
    if (this.entries.size >= this.maxEntries && !this.entries.has(path)) {
      const oldest = this.entries.keys().next().value;
      if (oldest !== undefined) this.entries.delete(oldest);
    }
    this.entries.set(path, { stat, at });
  }

  resetError() {
    this.failedAt = -Infinity;
  }

  clear() {
    this.cancelPending();
    this.pending = new Map();
    this.entries.clear();
    this.failedAt = -Infinity;
  }
}
