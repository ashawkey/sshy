/** Path helpers for the file browser (POSIX paths on ssh hosts, native locally). */

export function isWindowsPath(p: string): boolean {
  return /^[A-Za-z]:([\\/]|$)/.test(p) || p.startsWith("\\\\");
}

function sepOf(p: string): string {
  return isWindowsPath(p) ? "\\" : "/";
}

/**
 * A terminal's working directory as an absolute path: `~` and `~/…` are
 * expanded with `home`; anything that isn't absolute gives null.
 */
export function resolveWorkdir(dir: string | null | undefined, home: string): string | null {
  if (!dir) return null;
  if (dir === "~") return home;
  if (dir.startsWith("~/") || (isWindowsPath(home) && dir.startsWith("~\\"))) return joinPath(home, dir.slice(2));
  if (dir.startsWith("/") || isWindowsPath(dir)) return dir;
  return null;
}

export function joinPath(dir: string, name: string): string {
  if (!name) return dir;
  const sep = sepOf(dir);
  return dir.endsWith("/") || dir.endsWith(sep) ? dir + name : dir + sep + name;
}

function trimSep(p: string, windows = isWindowsPath(p)): string {
  if (p.length <= 1 || /^[A-Za-z]:[\\/]$/.test(p)) return p;
  return p.replace(windows ? /[\\/]+$/ : /\/+$/, "");
}

function lastSep(p: string, windows = isWindowsPath(p)): number {
  return windows ? Math.max(p.lastIndexOf("/"), p.lastIndexOf("\\")) : p.lastIndexOf("/");
}

/** `path` relative to `root` ("" for root itself), or null if outside. */
export function relativeTo(root: string, path: string): string | null {
  const windows = isWindowsPath(root);
  const r = trimSep(windows ? root.replace(/\//g, "\\") : root);
  const p = trimSep(windows ? path.replace(/\//g, "\\") : path, windows);
  if (p === r) return "";
  const sep = windows ? "\\" : "/";
  const prefix = r.endsWith(sep) ? r : r + sep;
  return p.startsWith(prefix) ? p.slice(prefix.length) : null;
}

export function baseName(p: string): string {
  const t = trimSep(p);
  const i = lastSep(t);
  return i >= 0 && i < t.length - 1 ? t.slice(i + 1) : t;
}

export function parentPath(p: string): string | null {
  const t = trimSep(p);
  const i = lastSep(t);
  if (i < 0 || t === "/" || /^[A-Za-z]:[\\/]?$/.test(t)) return null;
  if (i === 0) return "/";
  const parent = t.slice(0, i);
  return /^[A-Za-z]:$/.test(parent) ? parent + "\\" : parent;
}

/** Shorten a path under `home` to `~/…` for display. */
export function tildePath(p: string, home: string | null): string {
  if (!home) return p;
  const rel = relativeTo(home, p);
  if (rel === null) return p;
  return rel ? `~${sepOf(home)}${rel}` : "~";
}

/** Fallback breadcrumb trail computed purely from a path (e.g. while loading or on error). */
export function pathCrumbs(p: string): { label: string; path: string }[] {
  const out: { label: string; path: string }[] = [];
  let cur: string | null = p;
  while (cur) {
    const parent = parentPath(cur);
    const label = parent === null ? cur : baseName(cur);
    out.push({ label, path: cur });
    cur = parent;
  }
  out.reverse();
  return out;
}

/** Shell command that changes into `dir` (POSIX shells, or PowerShell). */
export function cdCommand(dir: string, powershell: boolean): string {
  if (powershell) return `Set-Location -LiteralPath '${dir.replace(/'/g, "''")}'`;
  return `cd -- '${dir.replace(/'/g, "'\\''")}'`;
}

/**
 * Convert a Tauri `DragDropEvent` position into DOM CSS pixels for `elementFromPoint`.
 * wry reports Win32 physical pixels on Windows (WebView2), but logical points / CSS pixels
 * on macOS (WKWebView) and Linux (WebKitGTK) despite Tauri wrapping them in PhysicalPosition.
 */
export function dragClientPoint(
  x: number,
  y: number,
  platform: string,
  devicePixelRatio: number,
): { x: number; y: number } {
  if (platform === "windows") {
    const ratio = devicePixelRatio > 0 ? devicePixelRatio : 1;
    return { x: x / ratio, y: y / ratio };
  }
  return { x, y };
}

/**
 * Short human-readable label for a drop target directory: relative path when under `root`,
 * else `tildePath(dir, home)`.
 */
export function dropFolderLabel(dir: string, root: string | null, home: string | null): string {
  if (root) {
    const rel = relativeTo(root, dir);
    if (rel === "") return dir === home ? "~" : baseName(dir);
    if (rel !== null) return rel;
  }
  return tildePath(dir, home);
}

/**
 * Split a display path into a shrinkable parent prefix and an always-visible leaf segment
 * (e.g. `~/a/b/c` -> `{ prefix: "~/a/b", leaf: "/c" }`) so narrow UI never truncates the
 * target folder name.
 */
export function splitDisplayPath(p: string, windows = isWindowsPath(p) || p.startsWith("~\\")): { prefix: string; leaf: string } {
  const t = trimSep(p, windows);
  const i = lastSep(t, windows);
  if (i <= 0 || /^[A-Za-z]:[\\/]?$/.test(t)) return { prefix: "", leaf: t };
  return { prefix: t.slice(0, i), leaf: t.slice(i) };
}
