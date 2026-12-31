<script lang="ts">
  import { app, LOCAL, TUNNELS_TAB } from "../lib/app.svelte";
  import { splitDisplayPath, tildePath } from "../lib/paths";
  import Icon from "./Icon.svelte";
  import TabStrip from "./TabStrip.svelte";

  const running = $derived(app.tunnels.filter((t) => t.enabled && app.statuses[t.id]?.state === "running").length);
  const troubled = $derived(
    app.tunnels.some((t) => t.enabled && ["retrying", "error"].includes(app.statuses[t.id]?.state ?? "")),
  );
  const failed = $derived(app.tunnels.some((t) => t.enabled && app.statuses[t.id]?.state === "error"));
  const link = $derived(app.terms.find((t) => t.hoveredLink && app.visible.has(t.id))?.hoveredLink);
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

  <div class="tabs">
    <TabStrip />
    {#if link && !app.files.viewer && !app.contextMenu}
      <div class="term-link-tip">
        <Icon name={link.kind === "file" ? "file" : "link"} size={14} />
        {#if link.kind === "file"}
          {@const path = splitDisplayPath(tildePath(link.path, app.files.hosts[app.selected]?.home ?? null))}
          <span class="target mono">
            <span>{path.prefix}</span><span class="leaf">{path.leaf}{link.line ? `:${link.line}` : ""}</span>
          </span>
          <span class="hint">Shift+click <span>to preview</span></span>
        {:else}
          <span class="target mono"><span>{link.url}</span></span>
        {/if}
      </div>
    {/if}
  </div>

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
  .tabs {
    position: relative;
    container-type: inline-size;
    display: flex;
    flex: 1;
    min-width: 0;
    height: 100%;
  }
  /* Reuse the tab strip temporarily; never cover terminal output or resize the grid. */
  .term-link-tip {
    position: absolute;
    inset: 6px 0;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 0 10px;
    border-radius: 11px;
    background: var(--popover);
    border: 1px solid var(--line);
    color: var(--text-2);
    font-size: 12px;
    white-space: nowrap;
    overflow: hidden;
    pointer-events: none;
    animation: show-tip 0.1s 0.3s backwards;
  }
  @keyframes show-tip {
    from { opacity: 0; }
  }
  .term-link-tip :global(svg) {
    flex: none;
  }
  .target {
    display: flex;
    min-width: 0;
  }
  .target span {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .leaf {
    flex: none;
    max-width: 100%;
    color: var(--text);
  }
  .hint {
    margin-left: auto;
  }
  @container (max-width: 340px) {
    .hint span { display: none; }
  }
  @container (max-width: 200px) {
    .hint { display: none; }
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
