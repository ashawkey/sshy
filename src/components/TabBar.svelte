<script lang="ts">
  import { app, LOCAL, TUNNELS_TAB } from "../lib/app.svelte";
  import Icon from "./Icon.svelte";

  const running = $derived(Object.values(app.statuses).filter((s) => s.state === "running").length);
  const troubled = $derived(
    app.tunnels.some((t) => t.enabled && ["retrying", "error"].includes(app.statuses[t.id]?.state ?? "")),
  );

  function onStripDblClick(e: MouseEvent) {
    if (e.target === e.currentTarget) app.newTab();
  }
</script>

<div class="bar" data-tauri-drag-region>
  <button
    class="tab pinned"
    class:active={app.active === TUNNELS_TAB}
    onclick={() => app.activate(TUNNELS_TAB)}
    title="Tunnels & port forwarding"
    aria-label="Tunnels & port forwarding"
  >
    <Icon name="tunnel" size={16} />
    {#if running || troubled}
      <span class="pill" class:warn={troubled}>{running}</span>
    {/if}
  </button>

  <div class="strip" role="tablist" tabindex="-1" ondblclick={onStripDblClick} data-tauri-drag-region>
    {#each app.hostTabs as t (t.id)}
      <div
        class="tab"
        class:active={app.active === t.id}
        role="tab"
        tabindex="0"
        aria-selected={app.active === t.id}
        onclick={() => app.activate(t.id)}
        onkeydown={(e) => e.key === "Enter" && app.activate(t.id)}
        onauxclick={(e) => e.button === 1 && app.closeTab(t.id)}
        title={[t.proc, t.cwd, t.title].filter(Boolean).join(" — ")}
      >
        <span class="dot {app.hostConn[t.host]?.state === 'failed' && t.state === 'reconnecting' ? 'error' : t.state}"></span>
        <span class="title">{app.tabLabel(t)}</span>
        <button
          class="close"
          onclick={(e) => {
            e.stopPropagation();
            app.closeTab(t.id);
          }}
          title="Close"
        >
          <Icon name="close" size={12} />
        </button>
      </div>
    {/each}
    <button class="icon-btn add" onclick={() => app.newTab()} title="New terminal">
      <Icon name="plus" />
    </button>
  </div>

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
  .strip {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 4px;
    height: 100%;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .strip::-webkit-scrollbar {
    display: none;
  }
  .tab {
    position: relative;
    display: flex;
    align-items: center;
    gap: 7px;
    flex: 0 1 200px;
    min-width: 96px;
    height: 32px;
    padding: 0 5px 0 12px;
    border-radius: 11px;
    color: var(--text-2);
    cursor: pointer;
    transition:
      background 0.15s,
      color 0.15s;
  }
  .tab:hover {
    background: var(--hover);
    color: var(--text);
  }
  .tab.active {
    color: var(--text);
    font-weight: 560;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow), var(--glass-shine);
  }
  .pinned {
    flex: none;
    min-width: 0;
    gap: 5px;
    padding: 0 9px;
    font-weight: 560;
  }
  .title {
    flex: 1;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .close {
    display: grid;
    place-items: center;
    width: 22px;
    height: 22px;
    border-radius: 7px;
    opacity: 0;
    color: var(--text-3);
    transition: opacity 0.1s;
  }
  .tab:hover .close,
  .tab.active .close {
    opacity: 1;
  }
  .close:hover {
    background: var(--hover);
    color: var(--text);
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
  .add {
    flex: none;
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
