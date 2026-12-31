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

  onDestroy(() => clearInterval(clock));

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

  function afterName(id: string) {
    return app.tunnels.find((x) => x.id === id)?.name;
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
      case "waiting":
        return s.message ?? "waiting…";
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
      after: null,
    };
  }

  function browserUrl(t: TunnelDef) {
    const bind = t.kind === "local" ? t.bind?.trim().replace(/^\[(.*)\]$/, "$1") : "";
    const host = !bind || bind === "*" ? "localhost" : bind === "0.0.0.0" ? "127.0.0.1" : bind === "::" ? "::1" : bind;
    return `http://${host.includes(":") ? `[${host}]` : host}:${t.listenPort}`;
  }

  const logId = $derived(app.tunnels.some((t) => t.id === openLogs) ? openLogs : null);
  $effect(() => {
    const id = logId;
    logs = [];
    if (!id) return;
    let cancelled = false;
    let timer: ReturnType<typeof setTimeout>;
    const load = async () => {
      const result = await api.tunnelLogs(id).catch(() => []);
      if (cancelled) return;
      logs = result;
      timer = setTimeout(load, 1500);
    };
    void load();
    return () => {
      cancelled = true;
      clearTimeout(timer);
    };
  });

  async function remove(id: string) {
    if (confirmDelete !== id) {
      confirmDelete = id;
      setTimeout(() => confirmDelete === id && (confirmDelete = null), 3000);
      return;
    }
    confirmDelete = null;
    if (openLogs === id) openLogs = null;
    await app.deleteTunnel(id);
  }
</script>

<div class="panel">
  <header>
    <div>
      <h2>Persistent commands</h2>
      <p>Tunnels, port forwards and other commands, kept alive in the background, restarted on failure and after the system wakes up.</p>
    </div>
    <button class="btn primary" onclick={() => newTunnel("local")}><Icon name="plus" size={14} />New</button>
  </header>

  {#if !app.tunnels.length}
    <div class="empty">
      <Icon name="tunnel" size={28} />
      <h3>Nothing here yet</h3>
      <p>
        Forward a remote port to <code>localhost</code> (like VS Code's port forwarding), run a SOCKS proxy with
        <code>ssh -D</code>, or keep any command running — on a server or on this computer. Enabled ones start with
        the app.
      </p>
    </div>
  {/if}

  {#each groups as g (g.host)}
    <section>
      <h3>
        <Icon name={g.host ? "server" : "terminal"} size={13} />
        {g.host || "This computer"}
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
                {#if t.after && afterName(t.after)}
                  <span class="after" title="Starts after this one is running">after {afterName(t.after)}</span>
                {/if}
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
              {#if (t.kind === "local" || (t.kind === "custom" && t.listenPort)) && st?.state === "running"}
                <button
                  class="icon-btn"
                  title="Open {browserUrl(t)}"
                  onclick={() => openUrl(browserUrl(t))}
                >
                  <Icon name="external" />
                </button>
              {/if}
              <button class="icon-btn" class:on={openLogs === t.id} title="Logs" onclick={() => (openLogs = openLogs === t.id ? null : t.id)}>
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
    margin-bottom: 14px;
  }
  h2 {
    margin: 0 0 2px;
    font-size: 19px;
    font-weight: 650;
    letter-spacing: -0.01em;
  }
  header p {
    margin: 0;
    color: var(--text-2);
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 36px 24px;
    text-align: center;
    color: var(--text-2);
    background: var(--glass-soft);
    border: 1px solid var(--line);
    border-radius: var(--radius-md);
    box-shadow: none;
  }
  .empty h3 {
    margin: 6px 0 0;
    color: var(--text);
    text-transform: none;
    font-size: 14px;
    letter-spacing: 0;
  }
  .empty p {
    max-width: 520px;
    line-height: 1.6;
    margin: 0;
  }
  code {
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
    color: var(--text-2);
  }
  .chip {
    padding: 0 7px;
    border-radius: 999px;
    font-size: 10.5px;
    line-height: 16px;
    background: var(--accent-soft);
    color: var(--accent);
  }
  .rows {
    padding: 4px;
    border-radius: var(--radius-md);
    background: var(--glass-strong);
  }
  .row {
    position: relative;
    display: flex;
    align-items: center;
    gap: 14px;
    padding: 10px 10px 10px 12px;
    border-radius: 11px;
    transition: background 0.15s;
  }
  .row:hover {
    background: var(--hover);
  }
  .row + .row::before {
    content: "";
    position: absolute;
    top: 0;
    left: 12px;
    right: 12px;
    height: 1px;
    background: var(--line);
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
    --k: var(--text-2);
    padding: 0 7px;
    border-radius: 6px;
    font-size: 10.5px;
    font-weight: 600;
    line-height: 17px;
    color: var(--k);
    background: color-mix(in srgb, var(--k) 13%, transparent);
  }
  .kind.local {
    --k: var(--accent);
  }
  .kind.dynamic {
    --k: var(--green);
  }
  .kind.remote {
    --k: var(--purple);
  }
  .after {
    font-size: 11px;
    color: var(--text-3);
  }
  .status {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: 11.5px;
    color: var(--text-2);
  }
  .line2 {
    margin-top: 3px;
    font-size: 11.5px;
    color: var(--text-2);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    user-select: text;
    -webkit-user-select: text;
  }
  .msg {
    margin-top: 4px;
    font-size: 11.5px;
    color: var(--orange);
    user-select: text;
    -webkit-user-select: text;
  }
  .msg.error {
    color: var(--red);
  }
  .actions {
    display: flex;
    gap: 2px;
  }
  .icon-btn.on {
    background: var(--active);
    color: var(--text);
  }
  .icon-btn.confirm {
    background: color-mix(in srgb, var(--red) 14%, transparent);
    color: var(--red);
  }
  .logs {
    margin: 0 8px 8px;
    padding: 10px 12px;
    max-height: 220px;
    overflow: auto;
    border-radius: var(--radius-sm);
    background: var(--code-bg);
    border: 1px solid var(--line);
    font-size: 11.5px;
    line-height: 1.5;
    color: var(--text-2);
    white-space: pre-wrap;
    word-break: break-all;
    user-select: text;
    -webkit-user-select: text;
  }

  /* iOS-style toggle */
  .switch {
    position: relative;
    flex: none;
    width: 38px;
    height: 22px;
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
    background: var(--active);
    transition: background 0.2s;
    pointer-events: none;
  }
  .switch span::after {
    content: "";
    position: absolute;
    top: 2px;
    left: 2px;
    width: 18px;
    height: 18px;
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 2px 5px rgba(0, 0, 0, 0.25);
    transition: transform 0.2s cubic-bezier(0.3, 1.4, 0.5, 1);
  }
  .switch input:checked + span {
    background: var(--green);
  }
  .switch input:checked + span::after {
    transform: translateX(16px);
  }
  .switch input:focus-visible + span {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
</style>
