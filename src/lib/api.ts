import { invoke, Channel } from "@tauri-apps/api/core";

export interface HostEntry {
  name: string;
  hostname: string | null;
  user: string | null;
  port: string | null;
  proxy_jump: string | null;
}

export type TunnelKind = "local" | "remote" | "dynamic" | "custom";

export interface TunnelDef {
  id: string;
  name: string;
  host: string;
  kind: TunnelKind;
  bind?: string | null;
  listenPort?: number | null;
  targetHost?: string | null;
  targetPort?: number | null;
  command?: string | null;
  enabled: boolean;
  /** Id of a tunnel to start after (waits until it is running). */
  after?: string | null;
}

export type TunnelState = "stopped" | "waiting" | "connecting" | "running" | "retrying" | "error";

export interface TunnelStatus {
  id: string;
  state: TunnelState;
  message: string | null;
  pid: number | null;
  since: number | null;
  retryAt: number | null;
  restarts: number;
  revision: number;
}

export type PtyEvent =
  | { type: "data"; data: string; bytes?: number }
  | { type: "exit"; code: number }
  | { type: "foreground"; busy: boolean; name: string | null }
  | { type: "cwd"; path: string };
export type PtyTarget = { kind: "local" } | { kind: "ssh"; host: string };

// ------------------------------------------------------------ file browser

export interface FileEntry {
  name: string;
  path: string;
  dir: boolean;
  size: number;
  mtime: number;
  hidden: boolean;
  symlink: boolean;
}

export interface Listing {
  path: string;
  parent: string | null;
  crumbs: { label: string; path: string }[];
  entries: FileEntry[];
  truncated: boolean;
}

export interface FileStat {
  path: string;
  dir: boolean;
  size: number;
  mtime: number;
}

export type PreviewKind = "text" | "image" | "video" | "audio" | "pdf" | "binary";

export interface Preview {
  path: string;
  name: string;
  size: number;
  mtime: number;
  kind: PreviewKind;
  mime: string | null;
  text: string | null;
  truncated: boolean;
  tail?: boolean;
}

export type TransferEvent =
  | { type: "progress"; done: number; total: number; files: number; file: string }
  | { type: "done" }
  | { type: "error"; message: string };

export interface SearchOpts {
  query: string;
  regex: boolean;
  caseSensitive: boolean;
  word: boolean;
  include: string[];
  exclude: string[];
}

export interface SearchMatch {
  line: number;
  text: string;
  ranges: [number, number][];
}

export interface SearchResult {
  files: { rel: string; path: string; matches: SearchMatch[] }[];
  total: number;
  reason: "limit" | "timeout" | "cancelled" | null;
  warning?: string;
  tool: "rg" | "grep";
}

export interface GitChange {
  rel: string;
  path: string;
  from: string | null;
  status: "M" | "A" | "D" | "R" | "C" | "U" | "?" | "T";
  staged: boolean;
  unstaged: boolean;
  added: number | null;
  removed: number | null;
}

export interface GitStatus {
  root: string | null;
  branch: string | null;
  upstream: string | null;
  ahead: number;
  behind: number;
  changes: GitChange[];
  truncated: boolean;
}

export interface GitDiff {
  status: "added" | "deleted" | "modified" | "unchanged" | "untracked";
  old: string;
  new: string;
  binary: boolean;
  tooLarge: boolean;
}

export interface GitCommit {
  hash: string;
  short: string;
  author: string;
  time: number;
  subject: string;
  path: string | null;
}

export const files = {
  home: (host: string) => invoke<string>("files_home", { host }),
  visible: (host: string | null) => invoke<void>("files_visible", { host }),
  list: (host: string, path: string) => invoke<Listing>("files_list", { host, path }),
  stat: (host: string, path: string) => invoke<FileStat | null>("files_stat", { host, path }),
  statMany: (host: string, paths: string[]) => invoke<(FileStat | null)[]>("files_stat_many", { host, paths }),
  exists: (host: string, dir: string, names: string[]) => invoke<string[]>("files_exists", { host, dir, names }),
  mkdir: (host: string, dir: string, name: string) => invoke<string>("files_mkdir", { host, dir, name }),
  read: (host: string, path: string, tail = false) => invoke<Preview>("files_read", { host, path, tail }),
  raw: (host: string, path: string, max: number) => invoke<ArrayBuffer>("files_raw", { host, path, max }),
  openLocal: (host: string, path: string) => invoke<void>("files_open_local", { host, path }),
  /** Copy `sources` on host `from` into folder `destDir` on host `to` (one side is @local). */
  transfer: (
    id: string,
    from: string,
    to: string,
    sources: string[],
    destDir: string,
    destName: string | null,
    onEvent: Channel<TransferEvent>,
    approved: string[],
  ) => invoke<void>("files_transfer", { id, from, to, sources, destDir, destName, onEvent, approved }),
  cancel: (id: string) => invoke<void>("files_cancel", { id }),
  find: (host: string, root: string) => invoke<{ paths: string[]; truncated: boolean }>("files_find", { host, root }),
  search: (host: string, root: string, opts: SearchOpts) => invoke<SearchResult>("files_search", { host, root, opts }),
  cancelSearch: (host: string) => invoke<void>("files_cancel_search", { host }),
  gitStatus: (host: string, path: string) => invoke<GitStatus>("git_status", { host, path }),
  gitDiff: (host: string, path: string, commit: string | null = null, repoPath: string | null = null, staged?: boolean) =>
    invoke<GitDiff>("git_diff", { host, path, commit, repoPath, staged }),
  gitLog: (host: string, path: string) => invoke<GitCommit[]>("git_log", { host, path }),
};

export const api = {
  platform: () => invoke<string>("platform"),
  quitRequested: () => invoke<boolean>("quit_requested"),
  listHosts: () => invoke<HostEntry[]>("list_hosts"),
  sshConfigPath: () => invoke<string | null>("ssh_config_path"),
  openSshConfig: () => invoke<void>("open_ssh_config"),

  /** `cwd`: directory to start in (local path, or for ssh one read from the prompt). */
  ptySpawn: async (id: string, target: PtyTarget, cols: number, rows: number, cwd: string | null, onEvent: Channel<PtyEvent>) => {
    await invoke<void>("pty_reserve", { id });
    await invoke<void>("pty_spawn", { id, target, cols, rows, cwd, onEvent });
  },
  ptyAck: (id: string, bytes: number) => invoke<void>("pty_ack", { id, bytes }),
  ptyWrite: (id: string, data: string) => invoke<void>("pty_write", { id, data }),
  ptyWriteBinary: (id: string, data: number[]) => invoke<void>("pty_write_binary", { id, data }),
  ptyResize: (id: string, cols: number, rows: number) => invoke<void>("pty_resize", { id, cols, rows }),
  ptyKill: (id: string) => invoke<void>("pty_kill", { id }),
  ptyKillAll: () => invoke<void>("pty_kill_all"),

  tunnelsGet: () => invoke<{ defs: TunnelDef[]; statuses: TunnelStatus[] }>("tunnels_get"),
  tunnelUpsert: (def: TunnelDef) => invoke<TunnelDef>("tunnel_upsert", { def }),
  tunnelDelete: (id: string) => invoke<void>("tunnel_delete", { id }),
  tunnelSetEnabled: (id: string, enabled: boolean) => invoke<void>("tunnel_set_enabled", { id, enabled }),
  tunnelRestart: (id: string) => invoke<void>("tunnel_restart", { id }),
  tunnelLogs: (id: string) => invoke<string[]>("tunnel_logs", { id }),
  tunnelPreview: (def: TunnelDef) => invoke<string>("tunnel_preview", { def }),

  storeRead: (name: string) => invoke<string | null>("store_read", { name }),
  storeWrite: (name: string, content: string) => invoke<void>("store_write", { name, content }),
  storeRemove: (name: string) => invoke<void>("store_remove", { name }),
};

export { Channel };
