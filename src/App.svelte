<script lang="ts">
  import { onMount, tick } from "svelte";
  import { app, matchShortcut, SIDEBAR_DEFAULT } from "./lib/app.svelte";
  import Sidebar from "./components/Sidebar.svelte";
  import TabBar from "./components/TabBar.svelte";
  import TunnelsPanel from "./components/TunnelsPanel.svelte";
  import TunnelEditor from "./components/TunnelEditor.svelte";
  import QuickSwitcher from "./components/QuickSwitcher.svelte";
  import ContextMenu from "./components/ContextMenu.svelte";
  import Panes from "./components/Panes.svelte";
  import FilesPanel from "./components/FilesPanel.svelte";
  import FileViewer from "./components/FileViewer.svelte";
  import { FILES_DEFAULT_W } from "./lib/files.svelte";
  import { files as filesApi } from "./lib/api";

  onMount(() => {
    void app.init();
    const onKey = (e: KeyboardEvent) => {
      if (app.editing) return;
      const s = matchShortcut(e);
      if (!s) return;
      if (app.quickSwitchOpen && s !== "quickSwitch") return;
      if (!app.files.viewer && !app.contextMenu && app.focused && app.sessions.get(app.focused)?.ownsShortcut(e)) return;
      app.closeContextMenu();
      e.preventDefault();
      e.stopPropagation();
      app.runShortcut(s);
    };
    // Capture phase so the shortcut never reaches xterm.
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  });

  // Ticks the reconnect countdown only while a host is actively waiting to retry.
  let now = $state(Date.now());
  const hasRetrying = $derived(
    Object.values(app.hostConn).some((c) => c.state === "retrying" && c.retryAt != null),
  );
  $effect(() => {
    if (!hasRetrying) return;
    now = Date.now();
    const t = setInterval(() => (now = Date.now()), 1000);
    return () => clearInterval(t);
  });

  // The backend keeps the session of the host the file panel shows; others close when idle.
  $effect(() => {
    void filesApi.visible(app.files.open ? app.selected : null).catch(() => {});
  });

  // Sidebar drag-to-resize state.
  let resizing = $state(false);
  function startResize(e: PointerEvent, side: "left" | "right" = "left") {
    if (e.button !== 0) return;
    if (side === "left" && app.sidebarCollapsed) return;
    e.preventDefault();
    resizing = true;
    const startX = e.clientX;
    const startW = side === "left" ? app.sidebarWidth : app.files.width;
    const onMove = (ev: PointerEvent) => {
      if (side === "left") app.setSidebarWidth(startW + (ev.clientX - startX));
      else app.files.setWidth(startW - (ev.clientX - startX));
    };
    const onUp = () => {
      resizing = false;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  }

  // Keep WebGL only on the terminals on screen, and focus the active pane.
  $effect(() => {
    const visible = app.visible;
    const focused = app.focused;
    const modalOpen = Boolean(app.editing || app.quickSwitchOpen || app.files.viewer);
    for (const t of app.terms) {
      app.sessions.get(t.id)?.setVisible(visible.has(t.id));
    }
    if (!focused || modalOpen) return;
    void tick().then(() => {
      for (const id of visible) app.sessions.get(id)?.fitNow();
      if (!app.searchOpen) app.sessions.get(focused)?.focus();
    });
  });

  const draggedTab = $derived(app.tabDrag ? app.tabs.find((t) => t.id === app.tabDrag?.tabId) : null);
</script>

<div
  class="app"
  class:collapsed={app.sidebarCollapsed}
  class:files-open={app.files.open}
  class:resizing
  class:tab-dragging={app.tabDrag !== null}
  style:--sidebar-w="{app.sidebarCollapsed ? 0 : app.sidebarWidth}px"
  style:--files-w="{app.files.open ? app.files.width : 0}px"
>
  <div class="sidebar-wrap">
    <Sidebar />
  </div>
  {#if !app.sidebarCollapsed}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div
      class="resizer"
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize sidebar"
      onpointerdown={startResize}
      ondblclick={() => app.setSidebarWidth(SIDEBAR_DEFAULT)}
    ></div>
  {/if}

  <main>
    <TabBar />
    <div class="content glass" class:terminal={app.activeTab !== null || app.files.viewer !== null}>
      <Panes {now} />
      {#if !app.activeTab}
        <TunnelsPanel />
      {/if}
      {#if app.files.viewer}
        {#key app.files.viewer.host}
          <FileViewer />
        {/key}
      {/if}
      {#if app.toast}
        <div class="toast" role="status">{app.toast}</div>
      {/if}
    </div>
  </main>

  {#if app.files.open}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div
      class="resizer right"
      role="separator"
      aria-orientation="vertical"
      aria-label="Resize file panel"
      onpointerdown={(e) => startResize(e, "right")}
      ondblclick={() => app.files.setWidth(FILES_DEFAULT_W)}
    ></div>
  {/if}
  <div class="files-wrap">
    {#if app.files.open}
      <FilesPanel />
    {/if}
  </div>
</div>

{#if app.editing}
  <TunnelEditor def={app.editing} />
{/if}
{#if app.quickSwitchOpen}
  <QuickSwitcher />
{/if}
{#if app.contextMenu}
  <ContextMenu menu={app.contextMenu} />
{/if}
{#if app.tabDrag && draggedTab}
  <div class="drag-ghost" style:left="{app.tabDrag.x + 12}px" style:top="{app.tabDrag.y + 12}px">
    <span class="dot {app.tabState(draggedTab)}"></span>
    <span>{app.tabLabel(draggedTab)}</span>
  </div>
{/if}

<style>
  /* Gaps live in main's margins, so a closed side column takes no space. */
  .app {
    --sidebar-w: 272px;
    --files-w: 0px;
    position: relative;
    display: grid;
    grid-template-columns: var(--sidebar-w) minmax(0, 1fr) var(--files-w);
    height: 100%;
    padding: 10px;
    transition: grid-template-columns 0.22s cubic-bezier(0.3, 1, 0.4, 1);
  }
  main {
    margin-left: 10px;
    transition: margin 0.22s cubic-bezier(0.3, 1, 0.4, 1);
  }
  .app.collapsed main {
    margin-left: 0;
  }
  .app.files-open main {
    margin-right: 10px;
  }
  .app.resizing,
  .app.resizing main {
    transition: none;
    cursor: col-resize;
    user-select: none;
  }
  .app.tab-dragging {
    cursor: grabbing;
    user-select: none;
  }
  .sidebar-wrap {
    min-width: 0;
    min-height: 0;
    display: flex;
    overflow: hidden;
  }
  .sidebar-wrap > :global(.sidebar) {
    flex: 1;
    min-width: 0;
  }
  .resizer {
    position: absolute;
    top: 10px;
    bottom: 10px;
    left: calc(10px + var(--sidebar-w));
    width: 10px;
    z-index: 4;
    cursor: col-resize;
  }
  .resizer::after {
    content: "";
    position: absolute;
    top: 24px;
    bottom: 24px;
    left: 4px;
    width: 2px;
    border-radius: 1px;
    background: transparent;
    transition: background 0.15s;
  }
  .resizer.right {
    left: auto;
    right: calc(10px + var(--files-w));
  }
  .resizer:hover::after,
  .app.resizing .resizer::after {
    background: var(--accent);
  }
  .files-wrap {
    min-width: 0;
    min-height: 0;
    display: flex;
    overflow: hidden;
  }
  .files-wrap > :global(.files) {
    flex: 1;
    min-width: 0;
  }
  .toast {
    position: absolute;
    left: 50%;
    bottom: 16px;
    z-index: 20;
    transform: translateX(-50%);
    max-width: min(560px, calc(100% - 32px));
    padding: 7px 14px;
    border-radius: 11px;
    background: var(--popover);
    border: 1px solid var(--line);
    box-shadow: var(--shadow);
    color: var(--text);
    font-size: 12.5px;
    animation: toast-in 0.15s ease-out;
  }
  @keyframes toast-in {
    from {
      opacity: 0;
      transform: translate(-50%, 6px);
    }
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
    display: flex;
    background: var(--term-bg);
  }
  .drag-ghost {
    position: fixed;
    z-index: 90;
    display: inline-flex;
    align-items: center;
    gap: 7px;
    max-width: 220px;
    padding: 5px 11px;
    border-radius: 10px;
    background: var(--glass-strong);
    -webkit-backdrop-filter: var(--blur);
    backdrop-filter: var(--blur);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow-lg);
    color: var(--text);
    font-size: 12.5px;
    font-weight: 560;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    pointer-events: none;
  }
</style>
