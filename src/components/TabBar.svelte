<script lang="ts">
  import { app, LOCAL, TUNNELS_TAB } from "../lib/app.svelte";
  import Icon from "./Icon.svelte";
  import TabStrip from "./TabStrip.svelte";

  const running = $derived(Object.values(app.statuses).filter((s) => s.state === "running").length);
  const troubled = $derived(
    app.tunnels.some((t) => t.enabled && ["retrying", "error"].includes(app.statuses[t.id]?.state ?? "")),
  );
  const failed = $derived(app.tunnels.some((t) => t.enabled && app.statuses[t.id]?.state === "error"));
  const mac = $derived(app.platform === "macos");
  const splitRight = $derived(mac ? "⌘D" : "Ctrl+Shift+D");
  const splitDown = $derived(mac ? "⇧⌘D" : "Ctrl+Shift+E");
</script>

<div class="bar" class:collapsed={app.sidebarCollapsed} data-tauri-drag-region>
  {#if app.sidebarCollapsed}
    <button
      class="icon-btn sidebar-btn"
      onclick={() => app.toggleSidebar()}
      title="Show sidebar"
      aria-label="Show sidebar"
    >
      <Icon name="sidebar" size={16} />
    </button>
  {/if}
  <button
    class="pinned"
    class:active={app.active === TUNNELS_TAB}
    onclick={() => app.activate(TUNNELS_TAB)}
    title="Persistent commands"
    aria-label="Persistent commands"
  >
    <Icon name="tunnel" size={16} />
    {#if running || troubled}
      <span class="pill" class:warn={troubled} class:error={failed}>{running}</span>
    {/if}
  </button>

  <TabStrip />

  {#if app.activeTab}
    <div class="split-actions">
      <button
        class="icon-btn sm"
        onclick={() => app.splitTab("h")}
        title="Split right ({splitRight})"
        aria-label="Split right"
      >
        <Icon name="splitH" size={14} />
      </button>
      <button
        class="icon-btn sm"
        onclick={() => app.splitTab("v")}
        title="Split down ({splitDown})"
        aria-label="Split down"
      >
        <Icon name="splitV" size={14} />
      </button>
    </div>
  {/if}

  <span class="where" data-tauri-drag-region>
    <Icon name={app.selected === LOCAL ? "terminal" : "server"} size={13} />
    {app.selected === LOCAL ? "local" : app.selected}
  </span>
  <button
    class="icon-btn files-btn"
    class:active={app.files.open}
    onclick={() => app.toggleFiles()}
    title="{app.files.open ? 'Hide' : 'Show'} files ({mac ? '⌘O' : 'Ctrl+Shift+O'})"
    aria-label="Toggle file browser"
    aria-pressed={app.files.open}
  >
    <Icon name="files" size={16} />
  </button>
</div>

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 44px;
    padding: 0 2px;
    min-width: 0;
  }
  /* macOS: leave room for traffic lights when the sidebar is collapsed. */
  :global([data-platform="macos"]) .bar.collapsed {
    padding-left: 74px;
  }
  .sidebar-btn {
    margin-right: 2px;
  }
  .pinned {
    position: relative;
    flex: none;
    display: flex;
    align-items: center;
    gap: 5px;
    height: 32px;
    margin-right: 2px;
    padding: 0 9px;
    border-radius: 11px;
    font-weight: 560;
    color: var(--text-2);
    cursor: pointer;
    background: var(--glass-soft);
    border: 1px solid var(--line);
    transition:
      background 0.15s,
      border-color 0.15s,
      color 0.15s;
  }
  .pinned:hover {
    background: var(--surface);
    border-color: color-mix(in srgb, var(--text) 14%, transparent);
    color: var(--text);
  }
  .pinned.active {
    color: var(--text);
    font-weight: 560;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow:
      0 1px 2px rgba(15, 23, 42, 0.08),
      0 3px 8px rgba(15, 23, 42, 0.07),
      var(--glass-shine);
  }
  .split-actions {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .pill {
    min-width: 16px;
    padding: 0 5px;
    border-radius: 8px;
    font-size: 11px;
    font-weight: 600;
    line-height: 16px;
    text-align: center;
    color: var(--green);
    background: color-mix(in srgb, var(--green) 16%, transparent);
  }
  .pill.warn {
    color: var(--orange);
    background: color-mix(in srgb, var(--orange) 16%, transparent);
  }
  .pill.error {
    color: #fff;
    background: var(--red);
  }
  .where {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0 6px 0 10px;
    max-width: 30%;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--text-3);
    font-size: 12px;
  }
</style>
