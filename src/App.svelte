<script lang="ts">
  import { onMount, tick } from "svelte";
  import { app, matchShortcut, TUNNELS_TAB } from "./lib/app.svelte";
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

<div class="backdrop"></div>

<div class="app" class:collapsed={app.collapsed}>
  <Sidebar />

  <main>
    <TabBar />
    <div class="content glass dark">
      {#each app.tabs as t (t.id)}
        <div
          class="slot"
          style:display={t.host === app.selected && app.active === t.id ? "block" : "none"}
          use:terminalSlot={t.id}
        ></div>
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
    --sidebar-w: 264px;
    display: grid;
    grid-template-columns: var(--sidebar-w) minmax(0, 1fr);
    gap: 10px;
    height: 100%;
    padding: 10px;
    transition: grid-template-columns 0.25s cubic-bezier(0.3, 1, 0.4, 1);
  }
  .app.collapsed {
    --sidebar-w: 62px;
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
    margin-top: 6px;
    overflow: hidden;
  }
  .slot {
    position: absolute;
    inset: 0;
  }
</style>
