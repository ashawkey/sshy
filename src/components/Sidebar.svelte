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
    {#if !app.collapsed}<span class="brand" data-tauri-drag-region>sshy</span>{/if}
    <button class="icon-btn" onclick={() => app.toggleSidebar()} title="Toggle sidebar">
      <Icon name="sidebar" />
    </button>
  </div>

  {#if !app.collapsed}
    <label class="search">
      <Icon name="search" size={14} />
      <input placeholder="Filter hosts" bind:value={filter} spellcheck="false" />
    </label>
  {/if}

  <div class="list">
    {#if !app.collapsed}<div class="section">Local</div>{/if}
    {@render hostItem(LOCAL, "Local terminal", "", true)}

    {#if !app.collapsed}
      <div class="section">
        <span>SSH hosts</span>
        <button class="icon-btn small" class:spin={refreshing} onclick={refresh} title="Reload ~/.ssh/config">
          <Icon name="refresh" size={13} />
        </button>
      </div>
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
</aside>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow: hidden;
    padding: 10px 8px;
  }
  .head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    height: 32px;
    padding: 0 4px 0 10px;
    margin-bottom: 6px;
  }
  :global([data-platform="macos"]) .head {
    margin-top: 26px; /* room for the traffic lights */
  }
  .collapsed .head {
    justify-content: center;
    padding: 0;
  }
  .brand {
    font-weight: 700;
    letter-spacing: 0.02em;
    font-size: 15px;
    background: linear-gradient(90deg, #fff, #b9c8ff);
    -webkit-background-clip: text;
    background-clip: text;
    color: transparent;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 4px 8px;
    padding: 0 10px;
    border-radius: 11px;
    background: rgba(0, 0, 0, 0.22);
    box-shadow: inset 0 0 0 1px var(--glass-line);
    color: var(--faint);
  }
  .search input {
    flex: 1;
    min-width: 0;
    border: 0;
    background: none;
    box-shadow: none;
    padding: 7px 0;
  }
  .list {
    flex: 1;
    overflow-y: auto;
    overflow-x: hidden;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .section {
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 10px 10px 4px;
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    color: var(--faint);
  }
  .divider {
    height: 1px;
    margin: 8px 10px;
    background: var(--glass-line);
  }
  .icon-btn.small {
    width: 22px;
    height: 22px;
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
    padding: 6px 8px;
    border-radius: 13px;
    text-align: left;
    transition: background 0.15s;
  }
  .collapsed .host {
    justify-content: center;
    padding: 6px 0;
  }
  .host:hover {
    background: rgba(255, 255, 255, 0.07);
  }
  .host.selected {
    background: var(--glass-fill-strong);
    box-shadow:
      inset 0 1px 0 rgba(255, 255, 255, 0.3),
      inset 0 0 0 1px rgba(255, 255, 255, 0.1),
      0 4px 14px rgba(0, 0, 0, 0.2);
  }
  .avatar {
    position: relative;
    flex: none;
    display: grid;
    place-items: center;
    width: 30px;
    height: 30px;
    border-radius: 10px;
    font-size: 11px;
    font-weight: 700;
    color: white;
    background: linear-gradient(145deg, hsl(var(--h) 75% 62%), hsl(calc(var(--h) + 40) 70% 48%));
    box-shadow:
      inset 0 1px 0 rgba(255, 255, 255, 0.45),
      0 2px 8px hsl(var(--h) 70% 40% / 0.4);
  }
  .avatar.local {
    background: linear-gradient(145deg, #4b5470, #2b3146);
    box-shadow:
      inset 0 1px 0 rgba(255, 255, 255, 0.3),
      0 2px 8px rgba(0, 0, 0, 0.3);
  }
  .live {
    position: absolute;
    right: -2px;
    bottom: -2px;
    width: 9px;
    height: 9px;
    border: 2px solid #1b1f30;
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
    font-weight: 500;
  }
  .sub {
    font-size: 11px;
    color: var(--faint);
  }
  .badges {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .count {
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 9px;
    font-size: 11px;
    line-height: 18px;
    text-align: center;
    background: rgba(255, 255, 255, 0.12);
    color: var(--muted);
  }
  .tun {
    display: grid;
    color: var(--faint);
  }
  .tun.ok {
    color: var(--ok);
  }
  .tun.warn {
    color: var(--warn);
  }
  .tun.error {
    color: var(--err);
  }
  .empty {
    margin: 6px 12px;
    color: var(--faint);
    font-size: 12px;
    line-height: 1.5;
  }
  code {
    font-family: var(--mono);
    font-size: 11px;
  }
</style>
