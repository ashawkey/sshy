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
}

export type PtyEvent =
  | { type: "data"; data: string }
  | { type: "exit"; code: number }
  | { type: "foreground"; busy: boolean; name: string | null }
  | { type: "cwd"; path: string };
export type PtyTarget = { kind: "local" } | { kind: "ssh"; host: string };

export const api = {
  platform: () => invoke<string>("platform"),
  listHosts: () => invoke<HostEntry[]>("list_hosts"),
  sshConfigPath: () => invoke<string | null>("ssh_config_path"),
  openSshConfig: () => invoke<void>("open_ssh_config"),

  /** `cwd`: directory to start in (local path, or for ssh one read from the prompt). */
  ptySpawn: (id: string, target: PtyTarget, cols: number, rows: number, cwd: string | null, onEvent: Channel<PtyEvent>) =>
    invoke<void>("pty_spawn", { id, target, cols, rows, cwd, onEvent }),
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
