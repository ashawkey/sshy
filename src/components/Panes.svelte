<script lang="ts">
  import { app, LOCAL, MAX_HOST_FAILURES } from "../lib/app.svelte";
  import { dividers, paneRects, type Divider, type Rect } from "../lib/layout";
  import Icon from "./Icon.svelte";
  import SearchBar from "./SearchBar.svelte";

  let { now }: { now: number } = $props();

  let rootEl: HTMLElement | undefined = $state();
  let resizing = $state<string | null>(null);

  const tab = $derived(app.activeTab);
  const rects = $derived(tab ? paneRects(tab.layout) : new Map<string, Rect>());
  const lines = $derived(tab ? dividers(tab.layout) : []);
  const split = $derived(rects.size > 1);

  /** Mount a terminal's xterm element into its slot (once; slots live as long as their terminal). */
  function terminalSlot(el: HTMLElement, id: string) {
    app.sessions.get(id)?.attach(el);
  }

  const pct = (v: number) => `${v * 100}%`;

  function reconnect(host: string) {
    app.reconnectHost(host);
    if (app.focused) app.sessions.get(app.focused)?.focus();
  }

  function retry(id: string) {
    const s = app.sessions.get(id);
    s?.retryNow();
    s?.focus();
  }

  function startResize(e: PointerEvent, d: Divider) {
    if (e.button !== 0 || !rootEl) return;
    e.preventDefault();
    const box = rootEl.getBoundingClientRect();
    resizing = d.path.join("");
    const onMove = (ev: PointerEvent) => {
      const ratio =
        d.dir === "h"
          ? (ev.clientX - box.left - d.rect.x * box.width) / (d.rect.w * box.width)
          : (ev.clientY - box.top - d.rect.y * box.height) / (d.rect.h * box.height);
      app.setSplitRatio(d.path, ratio);
    };
    const onUp = () => {
      resizing = null;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  }

  /** Divider position: the boundary line between the split's two halves. */
  function lineStyle(d: Divider) {
    const r = d.rect;
    return d.dir === "h"
      ? `left:${pct(r.x + r.w * d.ratio)};top:${pct(r.y)};height:${pct(r.h)}`
      : `top:${pct(r.y + r.h * d.ratio)};left:${pct(r.x)};width:${pct(r.w)}`;
  }
</script>

<div class="panes" class:resizing={resizing !== null} bind:this={rootEl}>
  {#each app.terms as t (t.id)}
    {@const r = rects.get(t.id)}
    {@const focused = split && app.focused === t.id}
    {@const drop = app.tabDrag?.pane === t.id ? app.tabDrag.zone : null}
    <!-- svelte-ignore a11y_no_static_element_interactions -->
    <div
      class="slot"
      class:split
      class:focused
      data-pane={t.id}
      style:display={r ? "block" : "none"}
      style:left={r ? pct(r.x) : null}
      style:top={r ? pct(r.y) : null}
      style:width={r ? pct(r.w) : null}
      style:height={r ? pct(r.h) : null}
      onpointerdown={() => app.focusPane(t.id)}
      use:terminalSlot={t.id}
    >
      {#if app.searchOpen && app.focused === t.id}
        <SearchBar />
      {:else if split}
        <button class="pane-close" onclick={() => app.closePane(t.id)} title="Close pane">
          <Icon name="close" size={12} />
        </button>
      {/if}
      {#if t.state === "reconnecting"}
        {@const conn = app.hostConn[t.host]}
        {#if conn?.state === "failed"}
          <div class="conn-card failed" role="alert">
            <div class="conn-title"><span class="dot error"></span>Can't connect to {t.host}</div>
            {#if conn.error}<div class="conn-error mono">{conn.error}</div>{/if}
            <div class="conn-note">Stopped after {MAX_HOST_FAILURES} retries.</div>
            <button class="btn primary small" onclick={() => reconnect(t.host)}>
              <Icon name="restart" size={13} />Reconnect
            </button>
          </div>
        {:else}
          {@const left = conn?.retryAt ? Math.max(0, Math.ceil((conn.retryAt - now) / 1000)) : 0}
          <div class="conn-card" role="status">
            <div class="conn-title">
              <span class="spinner"></span>
              {#if left > 0}
                Reconnecting in {left}s
                <span class="conn-note">· retry {conn!.failures} of {MAX_HOST_FAILURES}</span>
              {:else}
                Reconnecting…
              {/if}
            </div>
            {#if conn?.error}<div class="conn-error mono">{conn.error}</div>{/if}
            {#if left > 0}
              <button class="link" onclick={() => reconnect(t.host)}>Reconnect now</button>
            {/if}
          </div>
        {/if}
      {:else if t.state === "exited"}
        <div class="term-exited">
          <span>
            {t.host === LOCAL ? "Process exited" : "Session closed"}{t.detail?.code != null
              ? ` with code ${t.detail.code}`
              : ""}
          </span>
          <button class="btn small" onclick={() => retry(t.id)}>
            <Icon name="restart" size={13} />{t.host === LOCAL ? "Restart" : "Reconnect"}
          </button>
        </div>
      {/if}
      {#if drop}
        <div class="drop-preview {drop}" aria-hidden="true"></div>
      {/if}
    </div>
  {/each}

  {#each lines as d (d.path.join(""))}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div
      class="divider {d.dir}"
      class:active={resizing === d.path.join("")}
      style={lineStyle(d)}
      role="separator"
      aria-orientation={d.dir === "h" ? "vertical" : "horizontal"}
      aria-label="Resize panes"
      onpointerdown={(e) => startResize(e, d)}
      ondblclick={() => app.setSplitRatio(d.path, 0.5)}
    ></div>
  {/each}
</div>

<style>
  .panes {
    position: relative;
    flex: 1;
    min-width: 0;
    min-height: 0;
  }
  .panes.resizing {
    user-select: none;
  }
  .slot {
    position: absolute;
  }
  /* Focused pane of a split: a thin accent frame (drawn above the terminal, ignores the mouse). */
  .slot.split::after {
    content: "";
    position: absolute;
    inset: 0;
    z-index: 4;
    pointer-events: none;
    border: 1.5px solid transparent;
    transition: border-color 0.12s;
  }
  .slot.split.focused::after {
    border-color: color-mix(in srgb, var(--accent) 55%, transparent);
  }
  .pane-close {
    position: absolute;
    z-index: 6;
    top: 6px;
    right: 8px;
    display: grid;
    place-items: center;
    width: 20px;
    height: 20px;
    border-radius: 6px;
    color: var(--text-3);
    background: var(--surface);
    border: 1px solid var(--line);
    opacity: 0;
    transition: opacity 0.1s;
  }
  .slot:hover > .pane-close {
    opacity: 1;
  }
  .pane-close:hover {
    color: var(--text);
    background: var(--hover);
  }
  .divider {
    position: absolute;
    z-index: 5;
    background: var(--line);
    transition: background 0.12s;
  }
  .divider.h {
    width: 1px;
    margin-left: -0.5px;
    cursor: col-resize;
  }
  .divider.v {
    height: 1px;
    margin-top: -0.5px;
    cursor: row-resize;
  }
  /* A wider, invisible grab area. */
  .divider::after {
    content: "";
    position: absolute;
    inset: 0;
  }
  .divider.h::after {
    left: -4px;
    right: -4px;
  }
  .divider.v::after {
    top: -4px;
    bottom: -4px;
  }
  .divider:hover,
  .divider.active {
    background: var(--accent);
  }
  .drop-preview {
    position: absolute;
    z-index: 15;
    border-radius: 10px;
    background: color-mix(in srgb, var(--accent) 18%, transparent);
    border: 1.5px solid var(--accent);
    pointer-events: none;
  }
  .drop-preview.left {
    inset: 6px 50% 6px 6px;
  }
  .drop-preview.right {
    inset: 6px 6px 6px 50%;
  }
  .drop-preview.top {
    inset: 6px 6px 50% 6px;
  }
  .drop-preview.bottom {
    inset: 50% 6px 6px 6px;
  }
  .conn-card {
    position: absolute;
    z-index: 5;
    top: 12px;
    right: 16px;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 4px;
    max-width: min(460px, calc(100% - 32px));
    padding: 10px 12px;
    border-radius: 12px;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow);
    color: var(--text);
    font-size: 12.5px;
  }
  .conn-card.failed {
    top: 50%;
    left: 50%;
    right: auto;
    transform: translate(-50%, -50%);
    align-items: center;
    text-align: center;
    gap: 8px;
    padding: 18px 22px;
    border-radius: 16px;
    box-shadow: var(--shadow-lg);
  }
  .conn-title {
    display: flex;
    align-items: center;
    gap: 8px;
    font-weight: 600;
  }
  .failed .conn-title {
    font-size: 14px;
  }
  .conn-error {
    color: var(--red);
    font-size: 11.5px;
    overflow-wrap: anywhere;
    user-select: text;
    -webkit-user-select: text;
  }
  .conn-note {
    color: var(--text-3);
    font-weight: 400;
  }
  .conn-card .link {
    margin-left: -6px;
  }
  .spinner {
    width: 11px;
    height: 11px;
    border-radius: 50%;
    border: 1.5px solid var(--line);
    border-top-color: var(--orange);
    animation: spin 0.9s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
  .link {
    padding: 2px 6px;
    border-radius: 6px;
    color: var(--accent);
    font-weight: 550;
  }
  .link:hover {
    background: var(--accent-soft);
  }
  .term-exited {
    position: absolute;
    z-index: 5;
    left: 50%;
    bottom: 14px;
    transform: translateX(-50%);
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 6px 6px 6px 14px;
    border-radius: 12px;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow);
    color: var(--text-2);
    font-size: 12.5px;
    white-space: nowrap;
  }
  .btn.small {
    height: 28px;
    padding: 0 10px;
    font-size: 12.5px;
    gap: 5px;
  }
</style>
