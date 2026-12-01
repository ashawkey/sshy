<script lang="ts">
  import { onMount, tick } from "svelte";
  import { app, LOCAL, matchShortcut, MAX_HOST_FAILURES, TUNNELS_TAB } from "./lib/app.svelte";
  import Icon from "./components/Icon.svelte";
  import Sidebar from "./components/Sidebar.svelte";
  import TabBar from "./components/TabBar.svelte";
  import TunnelsPanel from "./components/TunnelsPanel.svelte";
  import TunnelEditor from "./components/TunnelEditor.svelte";

  onMount(() => {
    void app.init();
    const onKey = (e: KeyboardEvent) => {
      if (app.editing) return;
      const s = matchShortcut(e);
      if (!s) return;
      e.preventDefault();
      e.stopPropagation();
      app.runShortcut(s);
    };
    // Capture phase so the shortcut never reaches xterm.
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  });

  // Ticks the reconnect countdown in the status pill.
  let now = $state(Date.now());
  onMount(() => {
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });

  function reconnect(host: string) {
    app.reconnectHost(host);
    app.sessions.get(app.active)?.focus();
  }

  function retry(id: string) {
    const s = app.sessions.get(id);
    s?.retryNow();
    s?.focus();
  }

  /** Mount a tab's xterm element into its slot. */
  function terminalSlot(node: HTMLElement, id: string) {
    app.sessions.get(id)?.attach(node);
  }

  // Focus the terminal whenever the visible tab changes.
  $effect(() => {
    const id = app.active;
    if (id === TUNNELS_TAB || app.editing) return;
    void tick().then(() => {
      const s = app.sessions.get(id);
      s?.fitNow();
      s?.focus();
    });
  });
</script>

<div class="app" class:collapsed={app.collapsed}>
  <Sidebar />

  <main>
    <TabBar />
    <div class="content glass" class:terminal={app.active !== TUNNELS_TAB}>
      {#each app.tabs as t (t.id)}
        <div
          class="slot"
          style:display={t.host === app.selected && app.active === t.id ? "block" : "none"}
          use:terminalSlot={t.id}
        >
          {#if t.state === "reconnecting"}
            {@const conn = app.hostConn[t.host]}
            {#if conn?.state === "failed"}
              <div class="conn-card failed" role="alert">
                <div class="conn-title"><span class="dot error"></span>Can't connect to {t.host}</div>
                {#if conn.error}<div class="conn-error mono">{conn.error}</div>{/if}
                <div class="conn-note">Stopped after {MAX_HOST_FAILURES} retries.</div>
                <button class="btn primary small" onclick={() => reconnect(t.host)}>
                  <Icon name="restart" size={13} />Reconnect
                </button>
              </div>
            {:else}
              {@const left = conn?.retryAt ? Math.max(0, Math.ceil((conn.retryAt - now) / 1000)) : 0}
              <div class="conn-card" role="status">
                <div class="conn-title">
                  <span class="spinner"></span>
                  {#if left > 0}
                    Reconnecting in {left}s
                    <span class="conn-note">· retry {conn!.failures} of {MAX_HOST_FAILURES}</span>
                  {:else}
                    Reconnecting…
                  {/if}
                </div>
                {#if conn?.error}<div class="conn-error mono">{conn.error}</div>{/if}
                {#if left > 0}
                  <button class="link" onclick={() => reconnect(t.host)}>Reconnect now</button>
                {/if}
              </div>
            {/if}
          {:else if t.state === "exited"}
            <div class="term-exited">
              <span>
                {t.host === LOCAL ? "Process exited" : "Session closed"}{t.detail?.code != null ? ` with code ${t.detail.code}` : ""}
              </span>
              <button class="btn small" onclick={() => retry(t.id)}>
                <Icon name="restart" size={13} />{t.host === LOCAL ? "Restart" : "Reconnect"}
              </button>
            </div>
          {/if}
        </div>
      {/each}
      {#if app.active === TUNNELS_TAB}
        <TunnelsPanel />
      {/if}
    </div>
  </main>
</div>

{#if app.editing}
  <TunnelEditor def={app.editing} />
{/if}

<style>
  .app {
    --sidebar-w: 272px;
    display: grid;
    grid-template-columns: var(--sidebar-w) minmax(0, 1fr);
    gap: 10px;
    height: 100%;
    padding: 10px;
    transition: grid-template-columns 0.25s cubic-bezier(0.3, 1, 0.4, 1);
  }
  .app.collapsed {
    --sidebar-w: 58px;
  }
  :global([data-platform="macos"]) .app.collapsed {
    --sidebar-w: 78px;
  }
  main {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
  }
  .content {
    flex: 1;
    min-height: 0;
    margin-top: 4px;
    overflow: hidden;
    transition: background 0.2s;
  }
  /* Terminals sit on a solid, theme-matched surface for crisp text. */
  .content.terminal {
    background: var(--term-bg);
  }
  .slot {
    position: absolute;
    inset: 0;
  }
  .conn-card {
    position: absolute;
    z-index: 5;
    top: 12px;
    right: 16px;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    max-width: min(460px, calc(100% - 32px));
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow);
    color: var(--text);
    font-size: 12.5px;
  }
  .conn-card.failed {
    top: 50%;
    left: 50%;
    right: auto;
    transform: translate(-50%, -50%);
    align-items: center;
    text-align: center;
    gap: 8px;
    padding: 18px 22px;
    border-radius: 16px;
    box-shadow: var(--shadow-lg);
  }
  .conn-title {
    display: flex;
    align-items: center;
    gap: 8px;
    font-weight: 600;
  }
  .failed .conn-title {
    font-size: 14px;
  }
  .conn-error {
    color: var(--red);
    font-size: 11.5px;
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
  .conn-note {
    color: var(--text-3);
    font-weight: 400;
  }
  .conn-card .link {
    margin-left: -6px;
  }
  .spinner {
    width: 11px;
    height: 11px;
    border-radius: 50%;
    border: 1.5px solid var(--line);
    border-top-color: var(--orange);
    animation: spin 0.9s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .link {
    padding: 2px 6px;
    border-radius: 6px;
    color: var(--accent);
    font-weight: 550;
  }
  .link:hover {
    background: var(--accent-soft);
  }
  .term-exited {
    position: absolute;
    z-index: 5;
    left: 50%;
    bottom: 14px;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 6px 6px 14px;
    border-radius: 12px;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow);
    color: var(--text-2);
    font-size: 12.5px;
    white-space: nowrap;
  }
  .btn.small {
    height: 28px;
    padding: 0 10px;
    font-size: 12.5px;
    gap: 5px;
  }
</style>
