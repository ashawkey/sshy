<script lang="ts">
  import { onMount, tick } from "svelte";
  import { app, type ItemsContextMenu, type TerminalContextMenu } from "../lib/app.svelte";
  import Icon from "./Icon.svelte";

  let { menu }: { menu: TerminalContextMenu | ItemsContextMenu } = $props();

  type ActionEntry = {
    kind: "action";
    id: string;
    label: string;
    icon: string;
    shortcut?: string;
    disabled?: boolean;
    run: () => void;
  };
  type SepEntry = { kind: "sep"; id: string };
  type HeaderEntry = { kind: "url"; id: string; text: string };
  type Entry = ActionEntry | SepEntry | HeaderEntry;

  let menuEl: HTMLDivElement | undefined = $state();
  let pos = $state({ left: 0, top: 0, ready: false });
  let activeIndex = $state(-1);

  const mac = $derived(app.platform === "macos");

  const entries = $derived.by<Entry[]>(() => {
    if ("items" in menu) {
      const list: Entry[] = [];
      if (menu.title) list.push({ kind: "url", id: "title", text: menu.title });
      for (const it of menu.items) {
        if (it.sep && list.length) list.push({ kind: "sep", id: `sep-${it.id}` });
        list.push({ kind: "action", ...it });
      }
      return list;
    }
    const s = app.sessions.get(menu.termId);
    const termHost = app.terms.find((t) => t.id === menu.termId)?.host ?? app.selected;
    const hasSelection = s?.term.hasSelection() ?? false;
    const list: Entry[] = [];
    if (menu.link) {
      const link = menu.link;
      if (link.kind === "web") {
        list.push(
          { kind: "url", id: "url", text: link.url },
          { kind: "action", id: "open-link", label: "Open Link", icon: "external", run: () => s?.openLinkUrl(link.url) },
          { kind: "action", id: "copy-link", label: "Copy Link", icon: "link", run: () => s?.copyText(link.url) },
          { kind: "sep", id: "sep-link" },
        );
      } else {
        const display = link.line ? `${link.path}:${link.line}` : link.path;
        list.push(
          { kind: "url", id: "url", text: display },
          {
            kind: "action",
            id: "preview-file",
            label: "Preview File",
            icon: "eye",
            run: () => app.files.openViewer({ host: termHost, path: link.path, line: link.line }),
          },
          {
            kind: "action",
            id: "reveal-file",
            label: "Reveal in Files",
            icon: "folderOpen",
            run: () => void app.revealInFiles(termHost, link.path),
          },
          { kind: "action", id: "copy-path", label: "Copy Path", icon: "copy", run: () => s?.copyText(link.path) },
          { kind: "sep", id: "sep-link" },
        );
      }
    }
    list.push(
      {
        kind: "action",
        id: "copy",
        label: "Copy",
        icon: "copy",
        shortcut: mac ? "⌘C" : "Ctrl+Shift+C",
        disabled: !hasSelection,
        run: () => s?.copy(),
      },
      {
        kind: "action",
        id: "paste",
        label: "Paste",
        icon: "paste",
        shortcut: mac ? "⌘V" : "Ctrl+Shift+V",
        run: () => s?.paste(),
      },
      { kind: "sep", id: "sep-edit" },
      {
        kind: "action",
        id: "find",
        label: "Find",
        icon: "search",
        shortcut: mac ? "⌘F" : "Ctrl+Shift+F",
        run: () => app.openSearch(),
      },
      {
        kind: "action",
        id: "split-h",
        label: "Split Right",
        icon: "splitH",
        shortcut: mac ? "⌘D" : "Ctrl+Shift+D",
        run: () => app.splitTab("h"),
      },
      {
        kind: "action",
        id: "split-v",
        label: "Split Down",
        icon: "splitV",
        shortcut: mac ? "⇧⌘D" : "Ctrl+Shift+E",
        run: () => app.splitTab("v"),
      },
      { kind: "sep", id: "sep-clear" },
      {
        kind: "action",
        id: "clear",
        label: "Clear",
        icon: "clear",
        run: () => s?.clear(),
      },
    );
    return list;
  });

  const actionIndices = $derived(
    entries.flatMap((e, i) => (e.kind === "action" && !e.disabled ? [i] : [])),
  );

  // Position and clamp to viewport whenever the menu opens or repositions.
  $effect(() => {
    const { x, y } = menu;
    activeIndex = -1;
    pos = { left: x, top: y, ready: false };
    void tick().then(() => {
      if (!menuEl) return;
      const r = menuEl.getBoundingClientRect();
      const pad = 8;
      const left = Math.max(pad, Math.min(x, window.innerWidth - r.width - pad));
      const top = Math.max(pad, Math.min(y, window.innerHeight - r.height - pad));
      pos = { left, top, ready: true };
    });
  });

  function close(refocus = false) {
    const id = "termId" in menu ? menu.termId : null;
    app.closeContextMenu();
    if (refocus && id) app.sessions.get(id)?.focus();
  }

  function invoke(entry: ActionEntry) {
    if (entry.disabled) return;
    app.closeContextMenu();
    entry.run();
  }

  function step(delta: number) {
    if (!actionIndices.length) return;
    const cur = actionIndices.indexOf(activeIndex);
    const next = cur < 0 ? (delta > 0 ? 0 : actionIndices.length - 1) : (cur + delta + actionIndices.length) % actionIndices.length;
    activeIndex = actionIndices[next];
  }

  onMount(() => {
    const onPointerDown = (e: PointerEvent) => {
      if (menuEl && !menuEl.contains(e.target as Node)) close(false);
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        e.stopPropagation();
        close(true);
      } else if (e.key === "ArrowDown") {
        e.preventDefault();
        e.stopPropagation();
        step(1);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        e.stopPropagation();
        step(-1);
      } else if (e.key === "Enter" || e.key === " ") {
        const entry = entries[activeIndex];
        if (entry?.kind === "action") {
          e.preventDefault();
          e.stopPropagation();
          invoke(entry);
        }
      }
    };
    let lastW = window.innerWidth;
    let lastH = window.innerHeight;
    const onDismiss = () => close(false);
    const onResize = () => {
      if (window.innerWidth !== lastW || window.innerHeight !== lastH) {
        lastW = window.innerWidth;
        lastH = window.innerHeight;
        close(false);
      }
    };
    window.addEventListener("pointerdown", onPointerDown, true);
    window.addEventListener("keydown", onKeyDown, true);
    window.addEventListener("blur", onDismiss);
    window.addEventListener("resize", onResize);
    window.addEventListener("wheel", onDismiss, { passive: true });
    return () => {
      window.removeEventListener("pointerdown", onPointerDown, true);
      window.removeEventListener("keydown", onKeyDown, true);
      window.removeEventListener("blur", onDismiss);
      window.removeEventListener("resize", onResize);
      window.removeEventListener("wheel", onDismiss);
    };
  });
</script>

<div
  bind:this={menuEl}
  class="ctx-menu"
  class:ready={pos.ready}
  role="menu"
  tabindex="-1"
  style:left="{pos.left}px"
  style:top="{pos.top}px"
  onmousedown={(e) => e.preventDefault()}
  oncontextmenu={(e) => e.preventDefault()}
>
  {#each entries as entry, i (entry.id)}
    {#if entry.kind === "sep"}
      <div class="sep" role="separator"></div>
    {:else if entry.kind === "url"}
      <div class="url-head" title={entry.text}>{entry.text}</div>
    {:else}
      <button
        type="button"
        class="item"
        class:active={activeIndex === i}
        role="menuitem"
        disabled={entry.disabled}
        onmouseenter={() => !entry.disabled && (activeIndex = i)}
        onmouseleave={() => activeIndex === i && (activeIndex = -1)}
        onclick={() => invoke(entry)}
      >
        <span class="ico"><Icon name={entry.icon} size={14} /></span>
        <span class="label">{entry.label}</span>
        {#if entry.shortcut}
          <span class="kbd">{entry.shortcut}</span>
        {/if}
      </button>
    {/if}
  {/each}
</div>

<style>
  .ctx-menu {
    position: fixed;
    z-index: 85;
    min-width: 214px;
    max-width: 280px;
    padding: 5px;
    display: flex;
    flex-direction: column;
    gap: 1px;
    border-radius: 13px;
    background: var(--glass-strong);
    -webkit-backdrop-filter: var(--blur);
    backdrop-filter: var(--blur);
    border: 1px solid var(--line);
    box-shadow: var(--shadow-lg), var(--glass-shine);
    opacity: 0;
  }
  .ctx-menu.ready {
    opacity: 1;
    animation: menu-pop 0.11s ease-out;
  }
  .url-head {
    padding: 4px 9px 3px;
    font-family: var(--mono);
    font-size: 10.5px;
    color: var(--text-3);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sep {
    height: 1px;
    margin: 4px 7px;
    background: var(--line);
  }
  .item {
    display: flex;
    align-items: center;
    gap: 9px;
    width: 100%;
    height: 30px;
    padding: 0 9px;
    border-radius: 8px;
    color: var(--text);
    font-size: 12.5px;
    font-weight: 500;
    text-align: left;
    transition: background 0.08s;
  }
  .item.active:not(:disabled) {
    background: var(--accent-soft);
  }
  .item:disabled {
    opacity: 0.38;
    cursor: default;
  }
  .ico {
    flex: none;
    display: grid;
    place-items: center;
    color: var(--text-2);
  }
  .item.active:not(:disabled) .ico {
    color: var(--accent);
  }
  .label {
    flex: 1;
    min-width: 0;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .kbd {
    flex: none;
    margin-left: 12px;
    font-size: 11px;
    font-weight: 450;
    color: var(--text-3);
    letter-spacing: 0.01em;
  }
  @keyframes menu-pop {
    from {
      opacity: 0;
      transform: scale(0.96) translateY(-3px);
    }
  }
</style>
