<script lang="ts">
  import { app, LOCAL, TUNNELS_TAB } from "../lib/app.svelte";
  import Icon from "./Icon.svelte";
  import TabStrip from "./TabStrip.svelte";

  const running = $derived(Object.values(app.statuses).filter((s) => s.state === "running").length);
  const troubled = $derived(
    app.tunnels.some((t) => t.enabled && ["retrying", "error"].includes(app.statuses[t.id]?.state ?? "")),
  );

  function toggleTunnels() {
    if (app.tunnelsOpen && app.currentLayout) {
      app.tunnelsOpen = false;
      app.persistLayout();
    } else {
      app.activate(TUNNELS_TAB);
    }
  }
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
    class="tab pinned"
    class:active={app.tunnelsOpen}
    onclick={toggleTunnels}
    title="Persistent commands"
    aria-label="Persistent commands"
  >
    <Icon name="tunnel" size={16} />
    {#if running || troubled}
      <span class="pill" class:warn={troubled}>{running}</span>
    {/if}
  </button>

  {#if !app.isSplit && app.activeGroupId}
    <TabStrip groupId={app.activeGroupId} />
  {:else if app.isSplit}
    <div class="split-spacer" data-tauri-drag-region>
      {#if app.tunnelsOpen}
        <button class="back-btn" onclick={() => ((app.tunnelsOpen = false), app.persistLayout())}>
          <Icon name="terminal" size={13} />
          Back to split terminals
        </button>
      {/if}
    </div>
  {:else}
    <div class="split-spacer" data-tauri-drag-region>
      <button class="icon-btn" onclick={() => app.newTab()} title="New terminal">
        <Icon name="plus" />
      </button>
    </div>
  {/if}

  {#if !app.tunnelsOpen && app.currentLayout}
    <div class="split-actions">
      <button
        class="icon-btn sm"
        onclick={() => app.splitTab("h")}
        title="Split right (Mod+D)"
        aria-label="Split right"
      >
        <Icon name="splitH" size={14} />
      </button>
      <button
        class="icon-btn sm"
        onclick={() => app.splitTab("v")}
        title="Split down"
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
  .tab {
    position: relative;
    display: flex;
    align-items: center;
    gap: 7px;
    height: 32px;
    border-radius: 11px;
    color: var(--text-2);
    cursor: pointer;
    background: var(--glass-soft);
    border: 1px solid var(--line);
    transition:
      background 0.15s,
      border-color 0.15s,
      color 0.15s;
  }
  .tab:hover {
    background: var(--surface);
    border-color: color-mix(in srgb, var(--text) 14%, transparent);
    color: var(--text);
  }
  .tab.active {
    color: var(--text);
    font-weight: 560;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow:
      0 1px 2px rgba(15, 23, 42, 0.08),
      0 3px 8px rgba(15, 23, 42, 0.07),
      var(--glass-shine);
  }
  .pinned {
    flex: none;
    min-width: 0;
    gap: 5px;
    padding: 0 9px;
    font-weight: 560;
  }
  .split-spacer {
    flex: 1;
    min-width: 0;
    height: 100%;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0 4px;
  }
  .back-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 28px;
    padding: 0 10px;
    border-radius: 9px;
    background: var(--surface);
    border: 1px solid var(--line);
    color: var(--text-2);
    font-size: 12px;
    font-weight: 550;
  }
  .back-btn:hover {
    background: var(--hover);
    color: var(--text);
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
  .where {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 0 10px;
    max-width: 30%;
    overflow: hidden;
    white-space: nowrap;
    text-overflow: ellipsis;
    color: var(--text-3);
    font-size: 12px;
  }
</style>
