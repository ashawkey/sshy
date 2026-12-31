<script module lang="ts">
  // One open search follows focus across keyed pane slots. Only its match
  // counts and decorations belong to the currently mounted terminal.
  let query = $state("");
  let caseSensitive = $state(false);
  let regex = $state(false);
</script>

<script lang="ts">
  import { onDestroy, tick } from "svelte";
  import { app } from "../lib/app.svelte";
  import Icon from "./Icon.svelte";

  let resultIndex = $state(-1);
  let resultCount = $state(0);
  let inputEl: HTMLInputElement | undefined = $state();
  /** The query is not a valid regular expression (regex mode). */
  let invalid = $state(false);

  const session = $derived(app.focused ? app.sessions.get(app.focused) : undefined);

  onDestroy(() => {
    if (app.searchOpen) return;
    query = "";
    caseSensitive = regex = false;
  });

  // Focus & select when opened.
  $effect(() => {
    if (!app.searchOpen) return;
    void tick().then(() => {
      inputEl?.focus();
      inputEl?.select();
    });
  });

  // Subscribe to search match counts on the active session.
  $effect(() => {
    const s = session;
    resultIndex = -1;
    resultCount = 0;
    if (!s) return;
    const sub = s.onSearchResults((r) => {
      resultIndex = r.resultIndex;
      resultCount = r.resultCount;
    });
    return () => {
      sub.dispose();
      s.clearSearch();
    };
  });

  /** Run a search; xterm's search throws on an invalid regular expression. */
  function find(dir: "next" | "prev") {
    const s = session;
    if (!s || !query) return;
    const opts = { caseSensitive, regex };
    try {
      if (dir === "next") s.findNext(query, opts);
      else s.findPrevious(query, opts);
      invalid = false;
    } catch {
      invalid = true;
      s.clearSearch();
      resultIndex = -1;
      resultCount = 0;
    }
  }

  // Re-run search whenever query, flags, or active tab changes.
  $effect(() => {
    const s = session;
    void [query, caseSensitive, regex];
    invalid = false;
    if (!s) return;
    if (!query) {
      s.clearSearch();
      resultIndex = -1;
      resultCount = 0;
      return;
    }
    find("next");
  });

  function next() {
    find("next");
  }

  function prev() {
    find("prev");
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      app.closeSearch();
    } else if (e.key === "Enter") {
      e.preventDefault();
      if (e.shiftKey) prev();
      else next();
    }
  }

  const counter = $derived.by(() => {
    if (!query) return "";
    if (invalid) return "Invalid regex";
    if (resultCount === 0) return "No results";
    if (resultIndex < 0) return `${resultCount}`;
    return `${resultIndex + 1} / ${resultCount}`;
  });
</script>

<div class="search-bar" role="search" aria-label="Find in terminal">
  <Icon name="search" size={14} />
  <input
    bind:this={inputEl}
    bind:value={query}
    placeholder="Find in terminal…"
    spellcheck="false"
    onkeydown={onKey}
  />
  {#if counter}
    <span class="count" class:empty={resultCount === 0 || invalid}>{counter}</span>
  {/if}
  <button
    type="button"
    class="flag"
    class:on={caseSensitive}
    title="Match case"
    onclick={() => (caseSensitive = !caseSensitive)}
  >
    Aa
  </button>
  <button
    type="button"
    class="flag mono"
    class:on={regex}
    title="Use regular expression"
    onclick={() => (regex = !regex)}
  >
    .*
  </button>
  <button type="button" class="icon-btn sm" title="Previous match (Shift+Enter)" onclick={prev} disabled={!query}>
    <Icon name="arrowUp" size={13} />
  </button>
  <button type="button" class="icon-btn sm" title="Next match (Enter)" onclick={next} disabled={!query}>
    <Icon name="arrowDown" size={13} />
  </button>
  <button type="button" class="icon-btn sm" title="Close (Esc)" onclick={() => app.closeSearch()}>
    <Icon name="close" size={13} />
  </button>
</div>

<style>
  .search-bar {
    position: absolute;
    top: 10px;
    right: 16px;
    z-index: 10;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 4px 6px 4px 10px;
    border-radius: 12px;
    background: var(--glass-strong);
    -webkit-backdrop-filter: var(--blur);
    backdrop-filter: var(--blur);
    border: 1px solid var(--glass-border);
    box-shadow: var(--shadow);
    color: var(--text-2);
    max-width: calc(100% - 32px);
  }
  input {
    width: 190px;
    min-width: 80px;
    height: 26px;
    padding: 0 4px;
    border: 0;
    border-radius: 0;
    background: transparent;
    box-shadow: none;
    color: var(--text);
    font-size: 12.5px;
  }
  input:focus {
    border: 0;
    box-shadow: none;
  }
  .count {
    padding: 0 4px;
    font-size: 11px;
    color: var(--text-3);
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }
  .count.empty {
    color: var(--red);
  }
  .flag {
    height: 22px;
    padding: 0 5px;
    border-radius: 6px;
    font-size: 11px;
    font-weight: 600;
    color: var(--text-3);
    transition:
      background 0.12s,
      color 0.12s;
  }
  .flag:hover {
    background: var(--hover);
    color: var(--text);
  }
  .flag.on {
    background: var(--accent-soft);
    color: var(--accent);
  }
</style>
