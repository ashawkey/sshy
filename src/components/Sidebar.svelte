<script lang="ts">
  import { tick } from "svelte";
  import { app, LOCAL } from "../lib/app.svelte";
  import type { HostEntry } from "../lib/api";
  import { moveWithinGroup, sortByOrder } from "../lib/order";
  import Icon from "./Icon.svelte";

  let filter = $state("");
  let refreshing = $state(false);

  type GroupKey = "connected" | "hosts";

  /** All hosts in the user's saved order (unlisted ones in config order). */
  const sorted = $derived(sortByOrder(app.allHosts, app.hostOrder, (h) => h.name));
  /** Hosts with an open terminal tab form the "Connected" group. */
  const open = $derived(new Set(app.tabs.map((t) => t.host)));
  const groups = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const vis = q
      ? sorted.filter((h) => h.name.toLowerCase().includes(q) || (h.hostname ?? "").toLowerCase().includes(q))
      : sorted;
    return {
      connected: vis.filter((h) => open.has(h.name)),
      hosts: vis.filter((h) => !open.has(h.name)),
    } satisfies Record<GroupKey, HostEntry[]>;
  });

  // ---------------------------------------------------------- reordering
  // Pointer-based (not HTML5 drag & drop, which the desktop webviews handle
  // inconsistently). Rows are rearranged within their group, not while the
  // list is filtered.
  const DRAG_THRESHOLD = 4;
  let drag = $state<{ group: GroupKey; from: number; gap: number } | null>(null);
  let press: { group: GroupKey; from: number; x: number; y: number; gap: number; active: boolean; cancelled: boolean } | null =
    null;
  let swallowClick = false;
  const sections: Partial<Record<GroupKey, HTMLElement>> = {};

  const movable = (g: GroupKey) => !filter.trim() && groups[g].length > 1;

  function move(g: GroupKey, from: number, to: number) {
    if (from === to) return;
    const names = groups[g].map((h) => h.name);
    app.setHostOrder(moveWithinGroup(sorted.map((h) => h.name), names, from, to));
  }

  function onPointerDown(e: PointerEvent, g: GroupKey, i: number) {
    if (e.pointerType !== "mouse" || e.button !== 0 || !movable(g)) return;
    press = { group: g, from: i, x: e.clientX, y: e.clientY, gap: i, active: false, cancelled: false };
  }

  function onPointerMove(e: PointerEvent, g: GroupKey) {
    const p = press;
    if (!p || p.cancelled || p.group !== g) return;
    if (!(e.buttons & 1)) {
      press = null; // released outside before the drag started
      return;
    }
    if (!p.active) {
      if (Math.hypot(e.clientX - p.x, e.clientY - p.y) < DRAG_THRESHOLD) return;
      p.active = true;
      try {
        (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
      } catch {
        /* capture is best effort */
      }
    }
    const rows = [...(sections[g]?.querySelectorAll(".row") ?? [])];
    let gap = rows.length;
    for (const [i, row] of rows.entries()) {
      const r = row.getBoundingClientRect();
      if (e.clientY < r.top + r.height / 2) {
        gap = i;
        break;
      }
    }
    p.gap = gap;
    if (drag?.gap !== gap) drag = { group: g, from: p.from, gap };
  }

  function onPointerUp() {
    const p = press;
    press = null;
    drag = null;
    if (!p?.active) return;
    swallowClick = true;
    // A release that produces no click must not swallow a later one.
    setTimeout(() => (swallowClick = false), 0);
    if (!p.cancelled) move(p.group, p.from, p.gap > p.from ? p.gap - 1 : p.gap);
  }

  function onPointerCancel() {
    press = null;
    drag = null;
  }

  function onClickCapture(e: MouseEvent) {
    if (!swallowClick) return;
    swallowClick = false;
    e.preventDefault();
    e.stopPropagation();
  }

  // Escape cancels a drag in progress.
  $effect(() => {
    if (!drag) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || !press) return;
      e.preventDefault();
      e.stopPropagation();
      press.cancelled = true;
      drag = null;
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  });

  /** Keyboard reordering: Alt+↑ / Alt+↓ on a focused row. */
  async function onRowKey(e: KeyboardEvent, g: GroupKey, i: number, name: string) {
    if (!e.altKey || e.metaKey || e.ctrlKey || e.shiftKey) return;
    const to = e.key === "ArrowUp" ? i - 1 : e.key === "ArrowDown" ? i + 1 : -1;
    if (to < 0 || to >= groups[g].length || !movable(g)) return;
    e.preventDefault();
    move(g, i, to);
    await tick();
    sections[g]?.querySelector<HTMLElement>(`.row[data-name="${CSS.escape(name)}"] .host`)?.focus();
  }

  function dropClass(g: GroupKey, i: number) {
    const count = groups[g].length;
    // No marker where the drop would leave the row in place.
    const marked = drag && drag.group === g && drag.gap !== drag.from && drag.gap !== drag.from + 1;
    return [
      drag && drag.group === g && drag.from === i ? "dragging" : "",
      marked && drag!.gap === i ? "drop-before" : "",
      marked && drag!.gap === count && i === count - 1 ? "drop-after" : "",
    ].join(" ");
  }

  function subtitle(h: HostEntry) {
    if (!h.hostname && !h.user) return "";
    const host = h.hostname ?? h.name;
    return `${h.user ? h.user + "@" : ""}${host}${h.port && h.port !== "22" ? ":" + h.port : ""}`;
  }

  /** Connection state across this host's terminal tabs. */
  function liveState(host: string) {
    const tabs = app.terms.filter((t) => t.host === host);
    if (!tabs.length) return null;
    const conn = app.hostConn[host];
    if (conn?.state === "failed") return "error";
    if (tabs.some((t) => t.state === "reconnecting")) return "reconnecting";
    if (tabs.some((t) => t.state === "connected")) return "connected";
    if (tabs.some((t) => t.state === "connecting")) return "connecting";
    return null;
  }

  const themeIcon = $derived(app.theme === "light" ? "sun" : app.theme === "dark" ? "moon" : "sunMoon");
  const themeLabel = $derived(
    app.theme === "system" ? "Theme: follow system" : app.theme === "light" ? "Theme: light" : "Theme: dark",
  );

  async function refresh() {
    refreshing = true;
    await app.reloadHosts();
    setTimeout(() => (refreshing = false), 400);
  }
</script>

{#snippet hostItem(name: string, label: string, sub: string)}
  {@const live = liveState(name)}
  {@const count = app.tabs.filter((t) => t.host === name).length}
  {@const health = app.hostTunnelHealth(name)}
  <button
    class="host"
    class:selected={app.selected === name}
    onclick={() => app.selectHost(name)}
    title={sub ? `${label}\n${sub}` : label}
  >
    <span class="lead" title={live ?? "not connected"}>
        <span class="dot {live ?? 'idle'}"></span>
      </span>
      <span class="meta">
        <span class="name">{label}</span>
        {#if sub}<span class="sub">{sub}</span>{/if}
      </span>
      <span class="badges">
        {#if health}<span class="tun {health}" title="persistent commands"><Icon name="tunnel" size={12} /></span>{/if}
        {#if count}
          <span
            class="count"
            class:warn={live === "reconnecting"}
            class:error={live === "error"}
            title={live === "error"
              ? `Can't connect: ${app.hostConn[name]?.error ?? "connection failed"}`
              : live === "reconnecting"
                ? "Reconnecting…"
                : `${count} terminal${count > 1 ? "s" : ""}`}>{count}</span
          >
        {/if}
      </span>
  </button>
{/snippet}

{#snippet section(g: GroupKey)}
  <div class="group" role="list" bind:this={sections[g]}>
    {#each groups[g] as h, i (h.name)}
      <!-- Drag + Alt+↑/↓ handlers; the focusable control is the host button inside. -->
      <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
      <div
        class="row {dropClass(g, i)}"
        data-name={h.name}
        role="listitem"
        onpointerdown={(e) => onPointerDown(e, g, i)}
        onpointermove={(e) => onPointerMove(e, g)}
        onpointerup={onPointerUp}
        onpointercancel={onPointerCancel}
        onclickcapture={onClickCapture}
        onkeydown={(e) => onRowKey(e, g, i, h.name)}
      >
        {@render hostItem(h.name, h.name, subtitle(h))}
      </div>
    {/each}
  </div>
{/snippet}

<aside class="sidebar glass">
  <!-- macOS only: empty, draggable room for the traffic lights (hidden elsewhere). -->
  <div class="head" data-tauri-drag-region></div>

  <label class="filter">
    <Icon name="search" size={14} />
    <input placeholder="Filter hosts" bind:value={filter} spellcheck="false" />
  </label>

  <div class="list" class:reordering={drag !== null}>
    <h3>Local</h3>
    {@render hostItem(LOCAL, "Local terminal", "")}

    {#if groups.connected.length}
      <h3>Connected</h3>
      {@render section("connected")}
    {/if}

    <h3>
      <span>{groups.connected.length ? "Other hosts" : "SSH hosts"}</span>
      <span class="h-actions">
        <button class="icon-btn sm" onclick={() => app.openSshConfig()} title="Open ~/.ssh/config">
          <Icon name="edit" size={13} />
        </button>
        <button class="icon-btn sm" class:spin={refreshing} onclick={refresh} title="Reload ~/.ssh/config">
          <Icon name="refresh" size={13} />
        </button>
      </span>
    </h3>
    {@render section("hosts")}
    {#if !app.allHosts.length}
      <p class="empty">No <code>Host</code> entries found in <code>~/.ssh/config</code>.</p>
    {/if}
  </div>

  <div class="foot">
    <button class="icon-btn sm" onclick={() => app.cycleTheme()} title={themeLabel}>
      <Icon name={themeIcon} size={15} />
    </button>
    <button class="icon-btn sm" onclick={() => app.toggleSidebar()} title="Hide sidebar">
      <Icon name="sidebar" size={15} />
    </button>
  </div>
</aside>

<style>
  .sidebar {
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow: hidden;
  }
  /* Windows / Linux have a native title bar (with icon and name): the sidebar
     starts with the filter. */
  .head {
    display: none;
  }

  /* macOS: the traffic lights sit over the sidebar's top-left corner
     (trafficLightPosition in tauri.conf.json: x 24..78, centred at y 32, i.e.
     22px below the sidebar's top), so keep a draggable strip free for them. */
  :global([data-platform="macos"]) .head {
    display: block;
    flex: none;
    height: 40px;
  }
  :global([data-platform="macos"]) .filter {
    margin-top: 0;
  }

  .filter {
    display: flex;
    align-items: center;
    gap: 8px;
    /* Top edge level with the tab bar's tabs. */
    margin: 6px 10px 8px;
    padding: 0 8px 0 10px;
    height: 34px;
    border-radius: 11px;
    background: var(--surface);
    border: 1px solid var(--line);
    color: var(--text-3);
  }
  .filter:focus-within {
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }
  .filter input {
    flex: 1;
    min-width: 0;
    border: 0;
    outline: 0;
    padding: 0;
    background: transparent;
    box-shadow: none;
    font-size: 13px;
  }
  .list {
    flex: 1;
    overflow-y: auto;
    overflow-x: hidden;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 0 6px 8px;
  }
  h3 {
    display: flex;
    align-items: center;
    justify-content: space-between;
    height: 24px;
    margin: 12px 4px 4px 10px;
    color: var(--text-3);
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
  }
  .h-actions {
    display: flex;
    align-items: center;
    gap: 2px;
  }

  .spin :global(svg) {
    animation: spin 0.6s linear;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .group {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .row {
    position: relative;
  }
  .row.dragging {
    opacity: 0.5;
  }
  .row.drop-before::before,
  .row.drop-after::after {
    content: "";
    position: absolute;
    left: 8px;
    right: 8px;
    height: 2px;
    border-radius: 1px;
    background: var(--accent);
    pointer-events: none;
  }
  .row.drop-before::before {
    top: -2px;
  }
  .row.drop-after::after {
    bottom: -2px;
  }
  .list.reordering {
    cursor: grabbing;
    user-select: none;
  }
  .list.reordering .host {
    cursor: grabbing;
  }
  .host {
    position: relative;
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 7px 8px 7px 10px;
    border-radius: 13px;
    text-align: left;
    transition: background 0.15s;
  }

  .host:hover {
    background: var(--hover);
  }
  .host.selected {
    background: var(--glass-strong);
    box-shadow: var(--shadow), var(--glass-shine);
  }
  .lead {
    flex: none;
    display: grid;
    place-items: center;
    width: 10px;
  }
  .dot.idle {
    background: transparent;
    box-shadow: inset 0 0 0 1.5px var(--text-3);
    opacity: 0.6;
  }



  .meta {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .name,
  .sub {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .name {
    font-weight: 560;
    font-size: 13.5px;
  }
  .sub {
    font-size: 12px;
    color: var(--text-3);
  }
  .badges {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .count {
    min-width: 18px;
    padding: 0 5px;
    border-radius: 9px;
    font-size: 11px;
    font-weight: 600;
    line-height: 18px;
    text-align: center;
    background: var(--hover);
    color: var(--text-2);
  }
  .count.warn {
    background: color-mix(in srgb, var(--orange) 18%, transparent);
    color: var(--orange);
  }
  .count.error {
    background: var(--red);
    color: #fff;
  }
  .tun {
    display: grid;
    color: var(--text-3);
  }
  .tun.ok {
    color: var(--green);
  }
  .tun.warn {
    color: var(--orange);
  }
  .tun.error {
    color: var(--red);
  }
  .empty {
    margin: 6px 12px;
    color: var(--text-3);
    font-size: 12px;
    line-height: 1.5;
  }
  code {
    font-size: 11px;
  }
  .foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 4px;
    padding: 8px 8px 8px 10px;
    border-top: 1px solid var(--line);
  }

</style>
