<script lang="ts">
  import { app } from "../lib/app.svelte";
  import { detectDropZone, listPanes } from "../lib/layout";
  import Icon from "./Icon.svelte";

  const DRAG_THRESHOLD = 4;
  let stripEl: HTMLElement | undefined = $state();
  let swallowClick = false;

  /** Where a dragged tab would land: a bar slot, or the edge of a pane of the active tab. */
  function hitTest(tabId: string, x: number, y: number) {
    const bar = stripEl?.getBoundingClientRect();
    if (bar && y >= bar.top && y <= bar.bottom && x >= bar.left && x <= bar.right) {
      const tabEls = [...stripEl!.querySelectorAll<HTMLElement>(".tab")];
      let insertIndex = tabEls.length;
      for (const [i, el] of tabEls.entries()) {
        const r = el.getBoundingClientRect();
        if (x < r.left + r.width / 2) {
          insertIndex = i;
          break;
        }
      }
      return { insertIndex, pane: null, zone: null };
    }
    const active = app.activeTab;
    // A tab can join another tab of the same host, not itself.
    if (active && active.id !== tabId && !app.files.viewer) {
      for (const id of listPanes(active.layout)) {
        const el = document.querySelector<HTMLElement>(`[data-pane="${id}"]`);
        const r = el?.getBoundingClientRect();
        if (r && x >= r.left && x <= r.right && y >= r.top && y <= r.bottom) {
          return { insertIndex: null, pane: id, zone: detectDropZone(r, x, y) };
        }
      }
    }
    return { insertIndex: null, pane: null, zone: null };
  }

  function onPointerDown(e: PointerEvent, tabId: string) {
    if (e.pointerType !== "mouse" || e.button !== 0) return;
    if ((e.target as HTMLElement | null)?.closest(".close")) return;
    const startX = e.clientX;
    const startY = e.clientY;
    let active = false;

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("keydown", onKey, true);
    };
    const onKey = (ke: KeyboardEvent) => {
      if (ke.key !== "Escape") return;
      ke.preventDefault();
      ke.stopPropagation();
      app.tabDrag = null;
      cleanup();
    };
    const onMove = (me: PointerEvent) => {
      if (!active) {
        if (Math.hypot(me.clientX - startX, me.clientY - startY) < DRAG_THRESHOLD) return;
        active = true;
        window.addEventListener("keydown", onKey, true);
      }
      app.tabDrag = { tabId, x: me.clientX, y: me.clientY, ...hitTest(tabId, me.clientX, me.clientY) };
    };
    const onUp = (event: PointerEvent) => {
      const drag = event.type === "pointerup" ? app.tabDrag : null;
      app.tabDrag = null;
      cleanup();
      if (!active) return;
      swallowClick = true;
      setTimeout(() => (swallowClick = false), 0);
      if (!drag) return;
      if (drag.insertIndex !== null) {
        const from = app.hostTabs.findIndex((t) => t.id === tabId);
        app.moveTab(tabId, drag.insertIndex > from ? drag.insertIndex - 1 : drag.insertIndex);
      } else if (drag.pane && drag.zone) {
        app.mergeTab(tabId, drag.pane, drag.zone);
      }
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  }

  function onClickCapture(e: MouseEvent) {
    if (!swallowClick) return;
    swallowClick = false;
    e.preventDefault();
    e.stopPropagation();
  }

  /** Insertion marker while reordering (none right next to the dragged tab: a no-op). */
  function dropClass(i: number): string {
    const drag = app.tabDrag;
    if (drag?.insertIndex == null) return "";
    const from = app.hostTabs.findIndex((t) => t.id === drag.tabId);
    const idx = drag.insertIndex;
    if (idx === from || idx === from + 1) return "";
    if (idx === i) return "drop-before";
    if (idx === app.hostTabs.length && i === idx - 1) return "drop-after";
    return "";
  }
</script>

<div
  class="strip"
  role="tablist"
  tabindex="-1"
  data-tauri-drag-region
  bind:this={stripEl}
  onclickcapture={onClickCapture}
>
  {#each app.hostTabs as tab, i (tab.id)}
    {@const t = app.tabTerm(tab)}
    {@const panes = listPanes(tab.layout).length}
    <div
      class="tab {dropClass(i)}"
      class:active={app.active === tab.id}
      class:dragging={app.tabDrag?.tabId === tab.id}
      role="tab"
      tabindex="0"
      aria-selected={app.active === tab.id}
      onpointerdown={(e) => onPointerDown(e, tab.id)}
      onclick={() => app.activate(tab.id)}
      onkeydown={(e) => e.key === "Enter" && app.activate(tab.id)}
      onauxclick={(e) => e.button === 1 && app.closeTab(tab.id)}
      title={t ? [t.proc, t.cwd, t.title].filter(Boolean).join(" — ") : ""}
    >
      <span class="dot {app.tabState(tab)}"></span>
      <span class="title">{app.tabLabel(tab)}</span>
      {#if panes > 1}
        <span class="panes" title="{panes} panes"><Icon name="splitH" size={12} />{panes}</span>
      {/if}
      <button
        class="close"
        onclick={(e) => {
          e.stopPropagation();
          app.closeTab(tab.id);
        }}
        title={panes > 1 ? "Close tab and its panes" : "Close"}
      >
        <Icon name="close" size={12} />
      </button>
    </div>
  {/each}
  <button class="icon-btn add" onclick={() => app.newTab()} title="New terminal">
    <Icon name="plus" />
  </button>
</div>

<style>
  .strip {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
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
    background: var(--glass-soft);
    border: 1px solid var(--line);
    transition:
      background 0.15s,
      border-color 0.15s,
      color 0.15s,
      opacity 0.12s;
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
    /* A tight shadow: the scrolling strip clips anything past its vertical margin. */
    box-shadow:
      0 1px 2px rgba(15, 23, 42, 0.08),
      0 3px 8px rgba(15, 23, 42, 0.07),
      var(--glass-shine);
  }
  .tab.dragging {
    opacity: 0.45;
  }
  .tab.drop-before::before,
  .tab.drop-after::after {
    content: "";
    position: absolute;
    top: 4px;
    bottom: 4px;
    width: 2px;
    border-radius: 1px;
    background: var(--accent);
    pointer-events: none;
  }
  .tab.drop-before::before {
    left: -4px;
  }
  .tab.drop-after::after {
    right: -4px;
  }
  .title {
    flex: 1;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .panes {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 3px;
    color: var(--text-3);
    font-size: 11px;
    font-weight: 600;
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
  .add {
    flex: none;
  }
</style>
