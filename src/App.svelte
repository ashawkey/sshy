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

  onMount(() => {
    void app.init();
    const onKey = (e: KeyboardEvent) => {
      if (app.editing) return;
      const s = matchShortcut(e);
      if (!s) return;
      if (app.quickSwitchOpen && s !== "quickSwitch") return;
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

  // Sidebar drag-to-resize state.
  let resizing = $state(false);
  function startResize(e: PointerEvent) {
    if (e.button !== 0 || app.sidebarCollapsed) return;
    e.preventDefault();
    resizing = true;
    const startX = e.clientX;
    const startW = app.sidebarWidth;
    const onMove = (ev: PointerEvent) => {
      app.setSidebarWidth(startW + (ev.clientX - startX));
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
    const modalOpen = Boolean(app.editing || app.quickSwitchOpen);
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
  class:resizing
  class:tab-dragging={app.tabDrag !== null}
  style:--sidebar-w="{app.sidebarCollapsed ? 0 : app.sidebarWidth}px"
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
    <div class="content glass" class:terminal={app.activeTab !== null}>
      <Panes {now} />
      {#if !app.activeTab}
        <TunnelsPanel />
      {/if}
    </div>
  </main>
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
  .app {
    --sidebar-w: 272px;
    position: relative;
    display: grid;
    grid-template-columns: var(--sidebar-w) minmax(0, 1fr);
    gap: 10px;
    height: 100%;
    padding: 10px;
    transition: grid-template-columns 0.22s cubic-bezier(0.3, 1, 0.4, 1);
  }
  .app.collapsed {
    gap: 0;
  }
  .app.resizing {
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
  .resizer:hover::after,
  .app.resizing .resizer::after {
    background: var(--accent);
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
