<script lang="ts">
  import { app, type TabInfo } from "../lib/app.svelte";
  import { detectDropZone, type DropZone } from "../lib/layout";
  import Icon from "./Icon.svelte";

  let { groupId, compact = false }: { groupId: string; compact?: boolean } = $props();

  const group = $derived(app.groups[groupId]);
  const tabs = $derived.by((): TabInfo[] => {
    if (!group) return [];
    const map = new Map(app.tabs.map((t) => [t.id, t]));
    return group.tabIds.map((id) => map.get(id)).filter((t): t is TabInfo => Boolean(t));
  });

  const DRAG_THRESHOLD = 4;
  let swallowClick = false;

  function hitTest(clientX: number, clientY: number): {
    targetGroupId: string | null;
    zone: DropZone | null;
    insertIndex: number | null;
  } {
    // 1. Check if pointer is over any group's tab strip (for reorder / merge at index).
    const strips = document.querySelectorAll<HTMLElement>("[data-strip-group]");
    for (const el of strips) {
      const r = el.getBoundingClientRect();
      if (clientX >= r.left && clientX <= r.right && clientY >= r.top && clientY <= r.bottom) {
        const targetGroupId = el.dataset.stripGroup ?? null;
        if (!targetGroupId) continue;
        const tabEls = [...el.querySelectorAll<HTMLElement>(".tab")];
        let insertIndex = tabEls.length;
        for (const [i, tabEl] of tabEls.entries()) {
          const tr = tabEl.getBoundingClientRect();
          if (clientX < tr.left + tr.width / 2) {
            insertIndex = i;
            break;
          }
        }
        return { targetGroupId, zone: "center", insertIndex };
      }
    }

    // 2. Otherwise check if pointer is over any group's terminal body (5-zone split/merge).
    const bodies = document.querySelectorAll<HTMLElement>("[data-drop-group]");
    for (const el of bodies) {
      const r = el.getBoundingClientRect();
      if (clientX >= r.left && clientX <= r.right && clientY >= r.top && clientY <= r.bottom) {
        const targetGroupId = el.dataset.dropGroup ?? null;
        if (!targetGroupId) continue;
        return { targetGroupId, zone: detectDropZone(r, clientX, clientY), insertIndex: null };
      }
    }

    return { targetGroupId: null, zone: null, insertIndex: null };
  }

  function onTabPointerDown(e: PointerEvent, tabId: string) {
    if (e.pointerType !== "mouse" || e.button !== 0) return;
    if ((e.target as HTMLElement | null)?.closest(".close")) return;

    const startX = e.clientX;
    const startY = e.clientY;
    let active = false;
    let cancelled = false;

    const onKey = (ke: KeyboardEvent) => {
      if (ke.key !== "Escape") return;
      ke.preventDefault();
      ke.stopPropagation();
      cancelled = true;
      app.tabDrag = null;
      cleanup();
    };

    const onMove = (me: PointerEvent) => {
      if (cancelled) return;
      if (!(me.buttons & 1)) {
        cleanup();
        app.tabDrag = null;
        return;
      }
      if (!active) {
        if (Math.hypot(me.clientX - startX, me.clientY - startY) < DRAG_THRESHOLD) return;
        active = true;
        window.addEventListener("keydown", onKey, true);
      }
      const hit = hitTest(me.clientX, me.clientY);
      app.tabDrag = {
        tabId,
        fromGroupId: groupId,
        x: me.clientX,
        y: me.clientY,
        targetGroupId: hit.targetGroupId,
        zone: hit.zone,
        insertIndex: hit.insertIndex,
      };
    };

    const onUp = () => {
      const drag = app.tabDrag;
      app.tabDrag = null;
      cleanup();
      if (!active) return;
      swallowClick = true;
      setTimeout(() => (swallowClick = false), 0);
      if (!cancelled && drag?.targetGroupId && drag.zone) {
        app.moveTabByDrop(drag.tabId, drag.fromGroupId, drag.targetGroupId, drag.zone, drag.insertIndex);
      }
    };

    const cleanup = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      window.removeEventListener("keydown", onKey, true);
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

  function dropClass(i: number): string {
    const drag = app.tabDrag;
    if (!drag || drag.targetGroupId !== groupId || drag.insertIndex === null) return "";
    const idx = drag.insertIndex;
    const isSame = drag.fromGroupId === groupId;
    const fromIdx = isSame ? tabs.findIndex((t) => t.id === drag.tabId) : -1;
    // Skip no-op insertion markers right next to the dragged tab.
    if (isSame && (idx === fromIdx || idx === fromIdx + 1)) return "";
    if (idx === i) return "drop-before";
    if (idx === tabs.length && i === tabs.length - 1) return "drop-after";
    return "";
  }
</script>

<div
  class="strip"
  class:compact
  role="tablist"
  tabindex="-1"
  data-strip-group={groupId}
  data-tauri-drag-region={!compact ? "" : undefined}
  onclickcapture={onClickCapture}
>
  {#each tabs as t, i (t.id)}
    {@const isActive = !app.tunnelsOpen && group?.activeTabId === t.id}
    {@const isGroupFocused = !app.isSplit || app.activeGroupId === groupId}
    <div
      class="tab {dropClass(i)}"
      class:active={isActive && isGroupFocused}
      class:group-active={isActive && !isGroupFocused}
      class:dragging={app.tabDrag?.tabId === t.id}
      role="tab"
      tabindex="0"
      aria-selected={isActive}
      onpointerdown={(e) => onTabPointerDown(e, t.id)}
      onclick={() => app.activate(t.id, groupId)}
      onkeydown={(e) => (e.key === "Enter" || e.key === " ") && (e.preventDefault(), app.activate(t.id, groupId))}
      onauxclick={(e) => e.button === 1 && app.closeTab(t.id)}
      title={[t.proc, t.cwd, t.title].filter(Boolean).join(" — ")}
    >
      <span
        class="dot {app.hostConn[t.host]?.state === 'failed' && t.state === 'reconnecting' ? 'error' : t.state}"
      ></span>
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

  <button class="icon-btn add" class:sm={compact} onclick={() => app.newTab(app.selected, groupId)} title="New terminal">
    <Icon name="plus" size={compact ? 14 : 16} />
  </button>

  {#if compact}
    <span class="spacer"></span>
    <button
      class="icon-btn sm"
      onclick={(e) => app.splitTab(e.altKey ? "v" : "h", groupId)}
      title="Split right (Alt+click: split down)"
    >
      <Icon name="splitH" size={13} />
    </button>
  {/if}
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
  .strip.compact {
    flex: none;
    height: 36px;
    padding: 0 6px;
    gap: 4px;
    border-bottom: 1px solid var(--line);
    background: var(--glass-soft);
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
  .compact .tab {
    height: 26px;
    min-width: 76px;
    flex: 0 1 170px;
    padding: 0 4px 0 9px;
    border-radius: 8px;
    font-size: 12px;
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
  .tab.group-active {
    color: var(--text);
    background: var(--surface);
    border-color: color-mix(in srgb, var(--text) 14%, transparent);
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
  .compact .close {
    width: 18px;
    height: 18px;
    border-radius: 5px;
  }
  .tab:hover .close,
  .tab.active .close,
  .tab.group-active .close {
    opacity: 1;
  }
  .close:hover {
    background: var(--hover);
    color: var(--text);
  }
  .add {
    flex: none;
  }
  .spacer {
    flex: 1;
    min-width: 4px;
  }
</style>
