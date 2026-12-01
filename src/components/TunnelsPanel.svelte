<script lang="ts">
  import { onDestroy } from "svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { app, LOCAL } from "../lib/app.svelte";
  import { api, type TunnelDef, type TunnelKind } from "../lib/api";
  import Icon from "./Icon.svelte";

  let now = $state(Date.now());
  const clock = setInterval(() => (now = Date.now()), 1000);

  let openLogs = $state<string | null>(null);
  let logs = $state<string[]>([]);
  let confirmDelete = $state<string | null>(null);
  let logTimer: ReturnType<typeof setInterval> | null = null;

  onDestroy(() => {
    clearInterval(clock);
    if (logTimer) clearInterval(logTimer);
  });

  const currentHost = $derived(app.selected === LOCAL ? "" : app.selected);

  /** Selected host first, then the rest alphabetically. */
  const groups = $derived.by(() => {
    const map = new Map<string, TunnelDef[]>();
    for (const t of app.tunnels) {
      if (!map.has(t.host)) map.set(t.host, []);
      map.get(t.host)!.push(t);
    }
    const keys = [...map.keys()].sort((a, b) => {
      if (a === currentHost) return -1;
      if (b === currentHost) return 1;
      return a.localeCompare(b);
    });
    return keys.map((host) => ({ host, items: map.get(host)! }));
  });

  const KIND_LABEL: Record<TunnelKind, string> = {
    local: "Local",
    remote: "Remote",
    dynamic: "SOCKS",
    custom: "Command",
  };

  function describe(t: TunnelDef) {
    const bind = t.bind?.trim();
    const target = `${t.targetHost?.trim() || "localhost"}:${t.targetPort ?? "?"}`;
    switch (t.kind) {
      case "local":
        return `${bind || "localhost"}:${t.listenPort}  →  ${target} on ${t.host}`;
      case "remote":
        return `${t.host}:${t.listenPort}  →  ${target} on this machine`;
      case "dynamic":
        return `SOCKS5 proxy on ${bind || "localhost"}:${t.listenPort} via ${t.host}`;
      case "custom":
        return (t.command ?? "").replaceAll("{host}", t.host);
    }
  }

  function ago(ms: number | null) {
    if (!ms) return "";
    const s = Math.max(0, Math.floor((now - ms) / 1000));
    if (s < 60) return `${s}s`;
    if (s < 3600) return `${Math.floor(s / 60)}m`;
    if (s < 86400) return `${Math.floor(s / 3600)}h ${Math.floor((s % 3600) / 60)}m`;
    return `${Math.floor(s / 86400)}d`;
  }

  function statusText(t: TunnelDef) {
    const s = app.statuses[t.id];
    switch (s?.state) {
      case "running":
        return `running · ${ago(s.since)}`;
      case "connecting":
        return "connecting…";
      case "retrying": {
        const left = s.retryAt ? Math.max(0, Math.ceil((s.retryAt - now) / 1000)) : 0;
        return left > 0 ? `retrying in ${left}s` : "retrying…";
      }
      case "error":
        return "error";
      default:
        return "stopped";
    }
  }

  function newTunnel(kind: TunnelKind) {
    const host = currentHost || app.allHosts[0]?.name || "";
    app.editing = {
      id: "",
      name: "",
      host,
      kind,
      bind: "",
      listenPort: kind === "dynamic" ? 1080 : null,
      targetHost: "",
      targetPort: null,
      command: kind === "custom" ? "ssh -N -D 1080 {host}" : "",
      enabled: true,
    };
  }

  async function toggleLogs(id: string) {
    if (logTimer) clearInterval(logTimer);
    logTimer = null;
    if (openLogs === id) {
      openLogs = null;
      return;
    }
    openLogs = id;
    const load = async () => {
      logs = await api.tunnelLogs(id).catch(() => []);
    };
    await load();
    logTimer = setInterval(load, 1500);
  }

  async function remove(id: string) {
    if (confirmDelete !== id) {
      confirmDelete = id;
      setTimeout(() => confirmDelete === id && (confirmDelete = null), 3000);
      return;
    }
    confirmDelete = null;
    if (openLogs === id) await toggleLogs(id);
    await app.deleteTunnel(id);
  }
</script>

<div class="panel">
  <header>
    <div>
      <h2>Tunnels &amp; port forwarding</h2>
      <p>Kept alive in the background, restarted on failure and after the system wakes up.</p>
    </div>
    <div class="adds">
      <button class="btn primary" onclick={() => newTunnel("local")}><Icon name="plus" size={14} />Forward port</button>
      <button class="btn" onclick={() => newTunnel("dynamic")}><Icon name="socks" size={14} />SOCKS proxy</button>
      <button class="btn" onclick={() => newTunnel("remote")}><Icon name="arrowUp" size={14} />Remote</button>
      <button class="btn" onclick={() => newTunnel("custom")}><Icon name="command" size={14} />Command</button>
    </div>
  </header>

  {#if !app.tunnels.length}
    <div class="empty glass">
      <Icon name="tunnel" size={28} />
      <h3>No tunnels yet</h3>
      <p>
        Forward a remote port to <code>localhost</code> (like VS Code's port forwarding), run a SOCKS proxy with
        <code>ssh -D</code>, or supervise any custom command. Enabled tunnels start with the app.
      </p>
    </div>
  {/if}

  {#each groups as g (g.host)}
    <section>
      <h3>
        <Icon name="server" size={13} />
        {g.host || "(no host)"}
        {#if g.host === currentHost}<span class="chip">current</span>{/if}
      </h3>
      <div class="rows glass">
        {#each g.items as t (t.id)}
          {@const st = app.statuses[t.id]}
          <div class="row" class:off={!t.enabled}>
            <label class="switch" title={t.enabled ? "Stop" : "Start"}>
              <input
                type="checkbox"
                checked={t.enabled}
                onchange={(e) => app.setTunnelEnabled(t.id, e.currentTarget.checked)}
              />
              <span></span>
            </label>

            <div class="info">
              <div class="line1">
                <span class="name">{t.name}</span>
                <span class="kind {t.kind}">{KIND_LABEL[t.kind]}</span>
                <span class="status {st?.state ?? 'stopped'}">
                  <span class="dot {st?.state ?? 'stopped'}"></span>{statusText(t)}
                </span>
              </div>
              <div class="line2 mono" title={describe(t)}>{describe(t)}</div>
              {#if st?.message && (st.state === "retrying" || st.state === "error")}
                <div class="msg {st.state}">{st.message}</div>
              {/if}
            </div>

            <div class="actions">
              {#if t.kind === "local" && st?.state === "running"}
                <button
                  class="icon-btn"
                  title="Open http://localhost:{t.listenPort}"
                  onclick={() => openUrl(`http://localhost:${t.listenPort}`)}
                >
                  <Icon name="external" />
                </button>
              {/if}
              <button class="icon-btn" class:on={openLogs === t.id} title="Logs" onclick={() => toggleLogs(t.id)}>
                <Icon name="logs" />
              </button>
              {#if t.enabled}
                <button class="icon-btn" title="Restart" onclick={() => api.tunnelRestart(t.id)}>
                  <Icon name="restart" />
                </button>
              {/if}
              <button class="icon-btn" title="Edit" onclick={() => (app.editing = { ...t })}>
                <Icon name="edit" />
              </button>
              <button
                class="icon-btn"
                class:confirm={confirmDelete === t.id}
                title={confirmDelete === t.id ? "Click again to delete" : "Delete"}
                onclick={() => remove(t.id)}
              >
                <Icon name="trash" />
              </button>
            </div>
          </div>
          {#if openLogs === t.id}
            <pre class="logs mono">{logs.length ? logs.join("\n") : "(no output yet)"}</pre>
          {/if}
        {/each}
      </div>
    </section>
  {/each}
</div>

<style>
  .panel {
    position: absolute;
    inset: 0;
    overflow-y: auto;
    padding: 22px 26px 30px;
  }
  header {
    display: flex;
    flex-wrap: wrap;
    align-items: flex-end;
    justify-content: space-between;
    gap: 14px;
    margin-bottom: 18px;
  }
  h2 {
    margin: 0 0 4px;
    font-size: 19px;
    font-weight: 650;
  }
  header p {
    margin: 0;
    color: var(--muted);
  }
  .adds {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 36px 24px;
    text-align: center;
    color: var(--muted);
  }
  .empty h3 {
    margin: 6px 0 0;
    color: var(--text);
  }
  .empty p {
    max-width: 520px;
    line-height: 1.6;
    margin: 0;
  }
  code {
    font-family: var(--mono);
    font-size: 12px;
    color: var(--text);
  }
  section {
    margin-top: 18px;
  }
  h3 {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 0 8px 4px;
    font-size: 12px;
    font-weight: 600;
    color: var(--muted);
    letter-spacing: 0.02em;
  }
  .chip {
    padding: 1px 7px;
    border-radius: 999px;
    font-size: 10px;
    background: rgba(130, 168, 255, 0.22);
    color: #cfdcff;
  }
  .rows {
    --radius: 16px;
    padding: 4px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 10px 10px 10px 12px;
    border-radius: 12px;
    transition: background 0.15s;
  }
  .row:hover {
    background: rgba(255, 255, 255, 0.05);
  }
  .row + .row {
    box-shadow: 0 -1px 0 rgba(255, 255, 255, 0.06);
  }
  .row.off .info {
    opacity: 0.6;
  }
  .info {
    flex: 1;
    min-width: 0;
  }
  .line1 {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .name {
    font-weight: 600;
  }
  .kind {
    padding: 1px 7px;
    border-radius: 6px;
    font-size: 10.5px;
    font-weight: 600;
    background: rgba(255, 255, 255, 0.1);
    color: var(--muted);
  }
  .kind.local {
    background: rgba(130, 168, 255, 0.2);
    color: #c9d8ff;
  }
  .kind.dynamic {
    background: rgba(95, 224, 160, 0.18);
    color: #b6f3d3;
  }
  .kind.remote {
    background: rgba(255, 150, 200, 0.18);
    color: #ffd0e6;
  }
  .status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
    color: var(--muted);
  }
  .line2 {
    margin-top: 3px;
    font-size: 11.5px;
    color: var(--muted);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    user-select: text;
    -webkit-user-select: text;
  }
  .msg {
    margin-top: 4px;
    font-size: 11.5px;
    color: var(--warn);
    user-select: text;
    -webkit-user-select: text;
  }
  .msg.error {
    color: var(--err);
  }
  .actions {
    display: flex;
    gap: 2px;
  }
  .icon-btn.on {
    background: rgba(255, 255, 255, 0.12);
    color: var(--text);
  }
  .icon-btn.confirm {
    background: rgba(255, 107, 129, 0.22);
    color: var(--err);
  }
  .logs {
    margin: 0 8px 8px;
    padding: 10px 12px;
    max-height: 220px;
    overflow: auto;
    border-radius: 10px;
    background: rgba(0, 0, 0, 0.35);
    font-size: 11.5px;
    line-height: 1.5;
    color: #c9d0e4;
    white-space: pre-wrap;
    word-break: break-all;
    user-select: text;
    -webkit-user-select: text;
  }

  /* iOS-style glass toggle */
  .switch {
    position: relative;
    flex: none;
    width: 40px;
    height: 24px;
    cursor: pointer;
  }
  .switch input {
    position: absolute;
    opacity: 0;
    inset: 0;
    margin: 0;
    cursor: pointer;
  }
  .switch span {
    position: absolute;
    inset: 0;
    border-radius: 999px;
    background: rgba(255, 255, 255, 0.14);
    box-shadow: inset 0 0 0 1px var(--glass-line);
    transition: background 0.2s;
    pointer-events: none;
  }
  .switch span::after {
    content: "";
    position: absolute;
    top: 2px;
    left: 2px;
    width: 20px;
    height: 20px;
    border-radius: 50%;
    background: linear-gradient(180deg, #fff, #dfe5f5);
    box-shadow: 0 2px 6px rgba(0, 0, 0, 0.35);
    transition: transform 0.2s cubic-bezier(0.3, 1.4, 0.5, 1);
  }
  .switch input:checked + span {
    background: linear-gradient(180deg, #6fe6a8, #3fc884);
  }
  .switch input:checked + span::after {
    transform: translateX(16px);
  }
</style>
