<script lang="ts">
  import { tick } from "svelte";
  import { app, LOCAL, TUNNELS_TAB } from "../lib/app.svelte";
  import Icon from "./Icon.svelte";

  interface Item {
    id: string;
    kind: "tab" | "host" | "tunnel";
    label: string;
    sub: string;
    icon: string;
    dot?: string;
    run: () => void;
  }

  let query = $state("");
  let index = $state(0);
  let inputEl: HTMLInputElement | undefined = $state();
  let listEl: HTMLElement | undefined = $state();

  $effect(() => {
    void tick().then(() => inputEl?.focus());
  });

  const allItems = $derived.by((): Item[] => {
    const out: Item[] = [];

    // Open terminal tabs first for quick jumping.
    for (const t of app.tabs) {
      const hostName = t.host === LOCAL ? "Local terminal" : t.host;
      out.push({
        id: `tab:${t.id}`,
        kind: "tab",
        label: app.tabLabel(t),
        sub: hostName,
        icon: t.host === LOCAL ? "terminal" : "server",
        dot: app.tabState(t),
        run: () => {
          app.selected = t.host;
          app.activate(t.id);
        },
      });
    }

    // Local terminal & all SSH hosts.
    out.push({
      id: `host:${LOCAL}`,
      kind: "host",
      label: "Local terminal",
      sub: "This computer",
      icon: "terminal",
      run: () => app.selectHost(LOCAL),
    });

    for (const h of app.allHosts) {
      const sub = h.hostname
        ? `${h.user ? h.user + "@" : ""}${h.hostname}${h.port && h.port !== "22" ? ":" + h.port : ""}`
        : "SSH host";
      out.push({
        id: `host:${h.name}`,
        kind: "host",
        label: h.name,
        sub,
        icon: "server",
        run: () => app.selectHost(h.name),
      });
    }

    // Persistent commands / tunnels.
    for (const t of app.tunnels) {
      const st = app.statuses[t.id]?.state ?? "stopped";
      out.push({
        id: `tunnel:${t.id}`,
        kind: "tunnel",
        label: t.name,
        sub: `${t.host || "This computer"} · ${st}`,
        icon: "tunnel",
        dot: st,
        run: () => {
          if (t.host) app.selected = t.host;
          app.activate(TUNNELS_TAB);
        },
      });
    }

    return out;
  });

  const filtered = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (!q) return allItems;
    const words = q.split(/\s+/).filter(Boolean);
    return allItems.filter((item) => {
      const hay = `${item.label} ${item.sub} ${item.kind}`.toLowerCase();
      return words.every((w) => hay.includes(w));
    });
  });

  // Clamp selection when results shrink.
  $effect(() => {
    if (index >= filtered.length) index = Math.max(0, filtered.length - 1);
  });

  function choose(item: Item | undefined) {
    if (!item) return;
    item.run();
    app.closeQuickSwitch();
  }

  function scrollActiveIntoView() {
    void tick().then(() => {
      listEl?.querySelector<HTMLElement>(".item.selected")?.scrollIntoView({ block: "nearest" });
    });
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      app.closeQuickSwitch();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      if (filtered.length) {
        index = (index + 1) % filtered.length;
        scrollActiveIntoView();
      }
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (filtered.length) {
        index = (index - 1 + filtered.length) % filtered.length;
        scrollActiveIntoView();
      }
    } else if (e.key === "Enter") {
      e.preventDefault();
      choose(filtered[index]);
    }
  }

  const KIND_TAG: Record<Item["kind"], string> = {
    tab: "Tab",
    host: "Host",
    tunnel: "Tunnel",
  };
</script>

<div
  class="scrim"
  role="presentation"
  onclick={(e) => e.target === e.currentTarget && app.closeQuickSwitch()}
>
  <div class="palette" role="dialog" aria-label="Quick switcher">
    <div class="input-row">
      <Icon name="search" size={15} />
      <input
        bind:this={inputEl}
        bind:value={query}
        placeholder="Jump to host, tab, or persistent command…"
        spellcheck="false"
        onkeydown={onKey}
      />
      <kbd>Esc</kbd>
    </div>

    <div class="results" role="listbox" bind:this={listEl}>
      {#if !filtered.length}
        <div class="empty">No matching hosts, tabs, or tunnels.</div>
      {:else}
        {#each filtered as item, i (item.id)}
          <button
            type="button"
            class="item"
            class:selected={i === index}
            role="option"
            aria-selected={i === index}
            onmouseenter={() => (index = i)}
            onclick={() => choose(item)}
          >
            <span class="ico">
              <Icon name={item.icon} size={14} />
            </span>
            <span class="text">
              <span class="label">{item.label}</span>
              {#if item.sub}<span class="sub">{item.sub}</span>{/if}
            </span>
            {#if item.dot}
              <span class="dot {item.dot}"></span>
            {/if}
            <span class="tag">{KIND_TAG[item.kind]}</span>
          </button>
        {/each}
      {/if}
    </div>
  </div>
</div>

<style>
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 60;
    display: flex;
    justify-content: center;
    align-items: flex-start;
    padding: max(48px, 12vh) 16px 16px;
    background: rgba(10, 14, 24, 0.28);
    -webkit-backdrop-filter: blur(4px);
    backdrop-filter: blur(4px);
    animation: fade 0.12s;
  }
  .palette {
    width: min(520px, 100%);
    max-height: min(440px, 70vh);
    display: flex;
    flex-direction: column;
    overflow: hidden;
    border-radius: 18px;
    background: var(--glass-strong);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow-lg), var(--glass-shine);
    animation: pop 0.14s ease-out;
  }
  .input-row {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--line);
    color: var(--text-3);
  }
  .input-row input {
    flex: 1;
    min-width: 0;
    height: 28px;
    padding: 0;
    border: 0;
    border-radius: 0;
    background: transparent;
    box-shadow: none;
    color: var(--text);
    font-size: 14px;
  }
  .input-row input:focus {
    border: 0;
    box-shadow: none;
  }
  kbd {
    padding: 2px 6px;
    border-radius: 6px;
    border: 1px solid var(--line);
    background: var(--surface);
    color: var(--text-3);
    font-family: var(--mono);
    font-size: 10.5px;
  }
  .results {
    flex: 1;
    overflow-y: auto;
    padding: 6px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .empty {
    padding: 22px 12px;
    text-align: center;
    color: var(--text-3);
    font-size: 12.5px;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 8px 10px;
    border-radius: 11px;
    text-align: left;
    transition: background 0.1s;
  }
  .item.selected {
    background: var(--accent-soft);
  }
  .ico {
    flex: none;
    display: grid;
    place-items: center;
    color: var(--text-2);
  }
  .item.selected .ico {
    color: var(--accent);
  }
  .text {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .label {
    font-weight: 560;
    color: var(--text);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sub {
    font-size: 12px;
    color: var(--text-3);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tag {
    flex: none;
    padding: 1px 6px;
    border-radius: 6px;
    background: var(--hover);
    color: var(--text-3);
    font-size: 10.5px;
    font-weight: 550;
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: scale(0.98) translateY(-4px);
    }
  }
</style>
