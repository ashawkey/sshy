<script lang="ts">
  import { app, LOCAL } from "../lib/app.svelte";
  import type { HostEntry } from "../lib/api";
  import Icon from "./Icon.svelte";

  let filter = $state("");
  let refreshing = $state(false);

  const filtered = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    if (!q) return app.allHosts;
    return app.allHosts.filter(
      (h) => h.name.toLowerCase().includes(q) || (h.hostname ?? "").toLowerCase().includes(q),
    );
  });

  /** FNV-1a so similar names (node-01 / node-02) get distinct colours. */
  function hue(s: string) {
    let h = 0x811c9dc5;
    for (const c of s) h = Math.imul(h ^ c.charCodeAt(0), 0x01000193) >>> 0;
    return h % 360;
  }

  /** First + last word initial, then the trailing number without zero padding:
   *  "gcp-iad-cs-001" → "GC1", "gcp-iad-cs-001-vscode-02" → "GV2", "raspberry" → "RA". */
  function initials(name: string) {
    const parts = name.split(/[^a-zA-Z0-9]+/).filter(Boolean);
    const words = parts.filter((p) => !/^\d+$/.test(p));
    const nums = parts.filter((p) => /^\d+$/.test(p));
    const num = nums.length ? String(Number(nums[nums.length - 1])).slice(-2) : "";
    let letters = words.length >= 2 ? words[0][0] + words[words.length - 1][0] : (words[0] ?? name).slice(0, num ? 1 : 2);
    return (letters + num).toUpperCase().slice(0, 3);
  }


  function subtitle(h: HostEntry) {
    if (!h.hostname && !h.user) return "";
    const host = h.hostname ?? h.name;
    return `${h.user ? h.user + "@" : ""}${host}${h.port && h.port !== "22" ? ":" + h.port : ""}`;
  }

  /** Connection state across this host's terminal tabs. */
  function liveState(host: string) {
    const tabs = app.tabs.filter((t) => t.host === host);
    if (!tabs.length) return null;
    if (tabs.some((t) => t.state === "reconnecting")) return "reconnecting";
    if (tabs.some((t) => t.state === "connected")) return "connected";
    if (tabs.some((t) => t.state === "connecting")) return "connecting";
    return null;
  }

  const themeIcon = $derived(app.theme === "light" ? "sun" : app.theme === "dark" ? "moon" : "sunMoon");
  const themeLabel = $derived(
    app.theme === "system" ? "Theme: follow system" : app.theme === "light" ? "Theme: light" : "Theme: dark",
  );

  async function refresh() {
    refreshing = true;
    await app.reloadHosts();
    setTimeout(() => (refreshing = false), 400);
  }
</script>

{#snippet hostItem(name: string, label: string, sub: string, isLocal: boolean)}
  {@const live = liveState(name)}
  {@const count = app.tabs.filter((t) => t.host === name).length}
  {@const health = app.hostTunnelHealth(name)}
  <button
    class="host"
    class:selected={app.selected === name}
    onclick={() => app.selectHost(name)}
    title={sub ? `${label}\n${sub}` : label}
  >
    <span class="avatar" class:local={isLocal} style="--h:{hue(name)}">
      {#if isLocal}<Icon name="terminal" size={15} />{:else}{initials(label)}{/if}
      {#if live}<span class="live dot {live}"></span>{/if}
    </span>
    {#if !app.collapsed}
      <span class="meta">
        <span class="name">{label}</span>
        {#if sub}<span class="sub">{sub}</span>{/if}
      </span>
      <span class="badges">
        {#if health}<span class="tun {health}" title="tunnels"><Icon name="tunnel" size={12} /></span>{/if}
        {#if count}<span class="count">{count}</span>{/if}
      </span>
    {/if}
  </button>
{/snippet}

<aside class="sidebar glass" class:collapsed={app.collapsed}>
  <div class="head" data-tauri-drag-region>
    {#if !app.collapsed}
      <img class="logo" src="/icon.svg" alt="" data-tauri-drag-region />
      <span class="brand" data-tauri-drag-region>sshy</span>
    {/if}
    <button class="icon-btn" onclick={() => app.toggleSidebar()} title="Toggle sidebar">
      <Icon name="sidebar" />
    </button>
  </div>

  {#if !app.collapsed}
    <label class="filter">
      <Icon name="search" size={14} />
      <input placeholder="Filter hosts" bind:value={filter} spellcheck="false" />
    </label>
  {/if}

  <div class="list">
    {#if !app.collapsed}<h3>Local</h3>{/if}
    {@render hostItem(LOCAL, "Local terminal", "", true)}

    {#if !app.collapsed}
      <h3>
        <span>SSH hosts</span>
        <button class="icon-btn sm" class:spin={refreshing} onclick={refresh} title="Reload ~/.ssh/config">
          <Icon name="refresh" size={13} />
        </button>
      </h3>
    {:else}
      <div class="divider"></div>
    {/if}
    {#each filtered as h (h.name)}
      {@render hostItem(h.name, h.name, subtitle(h), false)}
    {/each}
    {#if !app.allHosts.length && !app.collapsed}
      <p class="empty">No <code>Host</code> entries found in <code>~/.ssh/config</code>.</p>
    {/if}
  </div>

  <div class="foot">
    <button class="icon-btn sm" onclick={() => app.cycleTheme()} title={themeLabel}>
      <Icon name={themeIcon} size={15} />
    </button>
  </div>
</aside>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow: hidden;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 12px 10px 8px 14px;
  }
  :global([data-platform="macos"]) .head {
    padding-top: 36px; /* room for the traffic lights */
  }
  .collapsed .head {
    justify-content: center;
    padding-left: 0;
    padding-right: 0;
  }
  .logo {
    width: 24px;
    height: 24px;
  }
  .brand {
    flex: 1;
    font-weight: 700;
    font-size: 16px;
    letter-spacing: -0.01em;
  }
  .filter {
    display: flex;
    align-items: center;
    gap: 8px;
    margin: 4px 10px 8px;
    padding: 0 8px 0 10px;
    height: 34px;
    border-radius: 11px;
    background: var(--surface);
    border: 1px solid var(--line);
    color: var(--text-3);
  }
  .filter:focus-within {
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }
  .filter input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    box-shadow: none;
    font-size: 13px;
  }
  .list {
    flex: 1;
    overflow-y: auto;
    overflow-x: hidden;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 0 6px 8px;
  }
  h3 {
    display: flex;
    align-items: center;
    justify-content: space-between;
    height: 24px;
    margin: 12px 4px 4px 10px;
    color: var(--text-3);
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
  }
  .divider {
    width: 36px;
    height: 1px;
    margin: 8px auto;
    background: var(--line);
  }
  .spin :global(svg) {
    animation: spin 0.6s linear;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .host {
    position: relative;
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 7px 8px 7px 10px;
    border-radius: 13px;
    text-align: left;
    transition: background 0.15s;
  }
  .collapsed .host {
    justify-content: center;
    padding: 6px 0;
  }
  .host:hover {
    background: var(--hover);
  }
  .host.selected {
    background: var(--glass-strong);
    box-shadow: var(--shadow), var(--glass-shine);
  }
  .avatar {
    position: relative;
    flex: none;
    display: grid;
    place-items: center;
    width: 30px;
    height: 30px;
    border-radius: 10px;
    font-size: 10.5px;
    font-weight: 700;
    color: white;
    background: linear-gradient(145deg, hsl(var(--h) 72% 60%), hsl(calc(var(--h) + 40) 68% 50%));
    box-shadow: inset 0 1px 0 rgba(255, 255, 255, 0.4);
  }
  .avatar.local {
    color: var(--text-2);
    background: var(--surface);
    border: 1px solid var(--line);
    box-shadow: none;
  }
  .live {
    position: absolute;
    right: -3px;
    bottom: -3px;
    width: 9px;
    height: 9px;
    border: 2px solid var(--popover);
    box-sizing: content-box;
  }
  .meta {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .name,
  .sub {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .name {
    font-weight: 560;
    font-size: 13.5px;
  }
  .sub {
    font-size: 12px;
    color: var(--text-3);
  }
  .badges {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .count {
    min-width: 18px;
    padding: 0 5px;
    border-radius: 9px;
    font-size: 11px;
    font-weight: 600;
    line-height: 18px;
    text-align: center;
    background: var(--hover);
    color: var(--text-2);
  }
  .tun {
    display: grid;
    color: var(--text-3);
  }
  .tun.ok {
    color: var(--green);
  }
  .tun.warn {
    color: var(--orange);
  }
  .tun.error {
    color: var(--red);
  }
  .empty {
    margin: 6px 12px;
    color: var(--text-3);
    font-size: 12px;
    line-height: 1.5;
  }
  code {
    font-size: 11px;
  }
  .foot {
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 8px 8px 8px 10px;
    border-top: 1px solid var(--line);
  }
  .collapsed .foot {
    justify-content: center;
    padding: 8px 0;
  }
</style>
