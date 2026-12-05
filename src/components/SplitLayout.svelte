<script lang="ts">
  import { app, LOCAL, MAX_HOST_FAILURES } from "../lib/app.svelte";
  import type { LayoutNode, TreePath } from "../lib/layout";
  import Icon from "./Icon.svelte";
  import TabStrip from "./TabStrip.svelte";
  import SearchBar from "./SearchBar.svelte";
  import Self from "./SplitLayout.svelte";

  let { node, path = [], now }: { node: LayoutNode; path?: TreePath; now: number } = $props();

  let splitEl: HTMLElement | undefined = $state();
  let dragging = $state(false);

  function terminalSlot(el: HTMLElement, id: string) {
    app.sessions.get(id)?.attach(el);
  }

  function reconnect(host: string) {
    app.reconnectHost(host);
    app.sessions.get(app.active)?.focus();
  }

  function retry(id: string) {
    const s = app.sessions.get(id);
    s?.retryNow();
    s?.focus();
  }

  function startSplitResize(e: PointerEvent) {
    if (e.button !== 0 || node.type !== "split" || !splitEl) return;
    e.preventDefault();
    dragging = true;
    const dir = node.dir;
    const rect = splitEl.getBoundingClientRect();

    const onMove = (ev: PointerEvent) => {
      const ratio = dir === "h" ? (ev.clientX - rect.left) / rect.width : (ev.clientY - rect.top) / rect.height;
      app.setSplitRatio(path, ratio);
    };

    const onUp = () => {
      dragging = false;
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
      for (const id of app.visibleTabIds) app.sessions.get(id)?.fitNow();
    };

    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
  }

  function resetRatio() {
    app.setSplitRatio(path, 0.5);
    for (const id of app.visibleTabIds) app.sessions.get(id)?.fitNow();
  }

  function dropPreviewZone(groupId: string) {
    const drag = app.tabDrag;
    if (!drag || drag.targetGroupId !== groupId || !drag.zone || drag.insertIndex !== null) return null;
    const g = app.groups[groupId];
    if (drag.zone !== "center" && drag.fromGroupId === groupId && (g?.tabIds.length ?? 0) <= 1) return null;
    return drag.zone;
  }
</script>

{#if node.type === "split"}
  <div class="split {node.dir}" class:dragging bind:this={splitEl}>
    <div class="branch" style:flex="{node.ratio} 1 0%">
      <Self node={node.a} path={[...path, "a"]} {now} />
    </div>
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div
      class="divider {node.dir}"
      role="separator"
      aria-orientation={node.dir === "h" ? "vertical" : "horizontal"}
      aria-label={node.dir === "h" ? "Resize split width" : "Resize split height"}
      onpointerdown={startSplitResize}
      ondblclick={resetRatio}
    ></div>
    <div class="branch" style:flex="{1 - node.ratio} 1 0%">
      <Self node={node.b} path={[...path, "b"]} {now} />
    </div>
  </div>
{:else}
  {@const group = app.groups[node.groupId]}
  {#if group}
    {@const focused = app.activeGroupId === group.id}
    {@const preview = dropPreviewZone(group.id)}
    <!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
    <div
      class="pane-group"
      role="group"
      class:multi={app.isSplit}
      class:focused={app.isSplit && focused}
      onpointerdown={() => {
        if (app.isSplit && app.activeGroupId !== group.id) app.focusGroup(group.id);
      }}
    >
      {#if app.isSplit}
        <TabStrip groupId={group.id} compact={true} />
      {/if}
      <div class="pane-body" data-drop-group={group.id}>
        {#if app.searchOpen && focused}
          <SearchBar />
        {/if}

        {#each group.tabIds as tabId (tabId)}
          {@const t = app.tabs.find((x) => x.id === tabId)}
          {#if t}
            <div
              class="slot"
              style:display={group.activeTabId === t.id ? "block" : "none"}
              use:terminalSlot={t.id}
            >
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
            </div>
          {/if}
        {/each}

        {#if preview}
          <div class="drop-preview {preview}" aria-hidden="true"></div>
        {/if}
      </div>
    </div>
  {/if}
{/if}

<style>
  .split {
    display: flex;
    width: 100%;
    height: 100%;
    min-width: 0;
    min-height: 0;
  }
  .split.h {
    flex-direction: row;
  }
  .split.v {
    flex-direction: column;
  }
  .split.dragging {
    user-select: none;
  }
  .branch {
    position: relative;
    min-width: 0;
    min-height: 0;
    display: flex;
  }
  .divider {
    position: relative;
    flex: none;
    z-index: 4;
    background: var(--line);
    transition: background 0.12s;
  }
  .divider.h {
    width: 1px;
    cursor: col-resize;
  }
  .divider.v {
    height: 1px;
    cursor: row-resize;
  }
  .divider::after {
    content: "";
    position: absolute;
    inset: 0;
  }
  .divider.h::after {
    left: -3px;
    right: -3px;
  }
  .divider.v::after {
    top: -3px;
    bottom: -3px;
  }
  .divider:hover,
  .split.dragging > .divider {
    background: var(--accent);
  }
  .pane-group {
    position: relative;
    flex: 1;
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  .pane-group.multi::before {
    content: "";
    position: absolute;
    top: 0;
    left: 0;
    right: 0;
    height: 2px;
    z-index: 6;
    background: transparent;
    pointer-events: none;
    transition: background 0.15s;
  }
  .pane-group.multi.focused::before {
    background: var(--accent);
  }
  .pane-body {
    position: relative;
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  .pane-group.multi:not(.focused) .pane-body {
    opacity: 0.9;
  }
  .slot {
    position: absolute;
    inset: 0;
  }
  .drop-preview {
    position: absolute;
    z-index: 15;
    border-radius: 10px;
    background: color-mix(in srgb, var(--accent) 18%, transparent);
    border: 1.5px solid var(--accent);
    pointer-events: none;
    transition: inset 0.08s ease-out;
  }
  .drop-preview.center {
    inset: 6px;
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
