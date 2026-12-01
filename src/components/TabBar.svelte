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
  >
    <Icon name="tunnel" size={15} />
    <span>Tunnels</span>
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
        title={t.title}
      >
        <span class="dot {t.state}"></span>
        <span class="title">{t.title}</span>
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
    gap: 6px;
    height: 44px;
    padding: 0 4px;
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
    padding: 0 6px 0 12px;
    border-radius: 12px;
    color: var(--muted);
    cursor: pointer;
    transition:
      background 0.15s,
      color 0.15s;
  }
  .tab:hover {
    background: rgba(255, 255, 255, 0.07);
    color: var(--text);
  }
  .tab.active {
    color: var(--text);
    background: var(--glass-fill-strong);
    -webkit-backdrop-filter: var(--glass-blur);
    backdrop-filter: var(--glass-blur);
    box-shadow:
      inset 0 1px 0 rgba(255, 255, 255, 0.35),
      inset 0 0 0 1px rgba(255, 255, 255, 0.12),
      0 6px 18px rgba(0, 0, 0, 0.25);
  }
  .pinned {
    flex: none;
    min-width: 0;
    padding: 0 12px;
    font-weight: 500;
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
    width: 20px;
    height: 20px;
    border-radius: 6px;
    opacity: 0;
    color: var(--muted);
    transition: opacity 0.1s;
  }
  .tab:hover .close,
  .tab.active .close {
    opacity: 1;
  }
  .close:hover {
    background: rgba(255, 255, 255, 0.14);
    color: var(--text);
  }
  .pill {
    min-width: 18px;
    height: 18px;
    padding: 0 5px;
    border-radius: 9px;
    font-size: 11px;
    line-height: 18px;
    text-align: center;
    color: #0a2a1a;
    background: var(--ok);
  }
  .pill.warn {
    background: var(--warn);
    color: #2a1d00;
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
    color: var(--faint);
    font-size: 12px;
  }
</style>
