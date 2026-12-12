<script lang="ts">
  import { onDestroy } from "svelte";
  import { app, LOCAL } from "../lib/app.svelte";
  import type { HostFiles } from "../lib/files.svelte";
  import { rangeRuns } from "../lib/fuzzy";
  import { fileIcon } from "../lib/filetype";
  import { baseName } from "../lib/paths";
  import { openFile } from "../lib/fileActions";
  import Icon from "./Icon.svelte";

  let { f, host }: { f: HostFiles; host: string } = $props();

  let collapsed = $state<Set<string>>(new Set());
  // The parent re-creates this view per host, so initial values are enough.
  // svelte-ignore state_referenced_locally
  const init = f.search;
  let include = $state(init.include.join(", "));
  let exclude = $state(init.exclude.join(", "));
  let showFilters = $state(init.include.length > 0 || init.exclude.length > 0);
  let timer: ReturnType<typeof setTimeout> | null = null;

  function schedule() {
    if (timer) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = null;
      void f.runSearch();
    }, 350);
  }

  function runNow() {
    if (timer) {
      clearTimeout(timer);
      timer = null;
    }
    void f.runSearch();
  }

  onDestroy(() => {
    if (timer) clearTimeout(timer);
  });

  function setOpt(k: "regex" | "caseSensitive" | "word") {
    f.search[k] = !f.search[k];
    schedule();
  }

  function setGlobs() {
    const split = (s: string) => s.split(",").map((x) => x.trim()).filter(Boolean);
    f.search.include = split(include);
    f.search.exclude = split(exclude);
    schedule();
  }

  function toggle(path: string) {
    const s = new Set(collapsed);
    if (s.has(path)) s.delete(path);
    else s.add(path);
    collapsed = s;
  }

  const r = $derived(f.searchResult);
  const reasonText = $derived(
    r?.reason === "limit" ? "Too many results; showing the first ones" : r?.reason === "timeout" ? "Search timed out; results are partial" : null,
  );
</script>

<div class="search">
  <div class="query">
    <Icon name="search" size={13} />
    <input
      placeholder="Search in {f.root ? baseName(f.root) : 'folder'}"
      spellcheck="false"
      bind:value={f.search.query}
      oninput={schedule}
      onkeydown={(e) => e.key === "Enter" && runNow()}
    />
    <button class="opt" class:on={f.search.caseSensitive} title="Match case" onclick={() => setOpt("caseSensitive")}>Aa</button>
    <button class="opt" class:on={f.search.word} title="Whole word" onclick={() => setOpt("word")}><u>ab</u></button>
    <button class="opt" class:on={f.search.regex} title="Regular expression" onclick={() => setOpt("regex")}>.*</button>
  </div>
  <button class="more" onclick={() => (showFilters = !showFilters)}>
    <Icon name={showFilters ? "chevronDown" : "chevronRight"} size={11} /> files to include / exclude
  </button>
  {#if showFilters}
    <input class="glob" placeholder="include, e.g. *.py, src/**" spellcheck="false" bind:value={include} onchange={setGlobs} />
    <input class="glob" placeholder="exclude, e.g. *.min.js, build" spellcheck="false" bind:value={exclude} onchange={setGlobs} />
  {/if}
</div>

<div class="results">
  {#if f.searching && !r}
    <div class="note">Searching…</div>
  {:else if f.searchError}
    <div class="note error">{f.searchError}</div>
  {:else if r}
    <div class="summary">
      {r.total} result{r.total === 1 ? "" : "s"} in {r.files.length} file{r.files.length === 1 ? "" : "s"}
      {#if r.tool === "grep"}<span title="ripgrep (rg) is not installed on {host === LOCAL ? 'this computer' : host}">· grep</span>{/if}
      {#if f.searching}<span>· searching…</span>{/if}
    </div>
    {#if reasonText}<div class="note warn">{reasonText}</div>{/if}
    {#each r.files as file (file.path)}
      {@const name = baseName(file.rel)}
      <button class="file" onclick={() => toggle(file.path)} title={file.rel}>
        <Icon name={collapsed.has(file.path) ? "chevronRight" : "chevronDown"} size={11} />
        <Icon name={fileIcon(name, false)} size={13} />
        <span class="fname">{name}</span>
        <span class="fdir">{file.rel.slice(0, file.rel.length - name.length).replace(/\/$/, "")}</span>
        <span class="count">{file.matches.length}{file.matches.length >= 50 ? "+" : ""}</span>
      </button>
      {#if !collapsed.has(file.path)}
        {#each file.matches as m, i (i)}
          <button class="match" onclick={() => openFile(host, file.path, m.line)} title="Line {m.line}">
            <span class="ln">{m.line}</span>
            <span class="text">{#each rangeRuns(m.text, m.ranges) as run, j (j)}{#if run.hit}<mark>{run.text}</mark>{:else}{run.text}{/if}{/each}</span>
          </button>
        {/each}
      {/if}
    {/each}
  {:else}
    <div class="note">Searches file contents under the current folder with ripgrep (or grep).</div>
  {/if}
</div>

<style>
  .search {
    flex: none;
    display: flex;
    flex-direction: column;
    gap: 4px;
    padding: 4px 8px 6px;
  }
  .query {
    display: flex;
    align-items: center;
    gap: 4px;
    height: 30px;
    padding: 0 3px 0 9px;
    border-radius: 10px;
    background: var(--surface);
    border: 1px solid var(--line);
    color: var(--text-3);
  }
  .query:focus-within {
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }
  .query input {
    flex: 1;
    min-width: 0;
    border: 0;
    padding: 0 2px;
    background: transparent;
    box-shadow: none;
    font-size: 12.5px;
  }
  .opt {
    flex: none;
    width: 24px;
    height: 22px;
    border-radius: 6px;
    font-family: var(--mono);
    font-size: 11px;
    color: var(--text-3);
  }
  .opt:hover {
    background: var(--hover);
  }
  .opt.on {
    background: var(--accent-soft);
    color: var(--accent);
  }
  .more {
    align-self: flex-start;
    display: flex;
    align-items: center;
    gap: 3px;
    color: var(--text-3);
    font-size: 11.5px;
  }
  .glob {
    height: 28px;
    padding: 0 9px;
    border-radius: 9px;
    font-size: 12px;
  }
  .results {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 0 6px 8px;
  }
  .summary {
    padding: 2px 6px 6px;
    color: var(--text-3);
    font-size: 11.5px;
  }
  .note {
    padding: 8px 6px;
    color: var(--text-3);
    font-size: 12px;
  }
  .note.error {
    color: var(--red);
    word-break: break-word;
  }
  .note.warn {
    color: var(--orange);
    padding-top: 0;
  }
  .file {
    display: flex;
    align-items: center;
    gap: 5px;
    width: 100%;
    height: 26px;
    padding: 0 6px 0 4px;
    border-radius: 7px;
    font-size: 12.5px;
    text-align: left;
    white-space: nowrap;
    color: var(--text);
  }
  .file :global(svg) {
    flex: none;
    color: var(--text-3);
  }
  .file:hover,
  .match:hover {
    background: var(--hover);
  }
  .fname {
    flex: none;
    max-width: 60%;
    overflow: hidden;
    text-overflow: ellipsis;
    font-weight: 560;
  }
  .fdir {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    text-align: left;
    color: var(--text-3);
    font-size: 11px;
  }
  .count {
    flex: none;
    padding: 0 6px;
    border-radius: 8px;
    background: var(--hover);
    color: var(--text-2);
    font-size: 10.5px;
    line-height: 16px;
  }
  .match {
    display: flex;
    align-items: baseline;
    gap: 8px;
    width: 100%;
    padding: 2px 6px 2px 24px;
    border-radius: 6px;
    text-align: left;
    font-family: var(--mono);
    font-size: 11.5px;
    color: var(--text-2);
  }
  .ln {
    flex: none;
    min-width: 2.5em;
    text-align: right;
    color: var(--text-3);
  }
  .text {
    flex: 1;
    min-width: 0;
    white-space: pre;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .text mark {
    background: color-mix(in srgb, var(--orange) 28%, transparent);
    color: var(--text);
    border-radius: 2px;
  }
</style>
