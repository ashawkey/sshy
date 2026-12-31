<script lang="ts">
  import { SvelteSet } from "svelte/reactivity";
  import { diffRows, diffStats, foldRows, splitRows } from "../lib/diff";
  import { findDiffMatches } from "../lib/find";

  type Hl = typeof import("../lib/highlight");
  let {
    old,
    new: next,
    lang,
    hl,
    split = false,
    targetRow,
  }: { old: string; new: string; lang: string | null; hl: Hl | null; split?: boolean; targetRow?: number } = $props();

  let open = $state<Set<number>>(new Set());
  // Keep continuous scrolling, mounting the Find target even before it intersects.
  const CHUNK = 250;
  let container: HTMLDivElement;
  const visible = new SvelteSet<number>();
  $effect(() => {
    // Expanding a gap can add chunks even when the diff was already virtual.
    void chunks;
    if (!virtual) return;
    const observer = new IntersectionObserver((entries) => {
      for (const { target, isIntersecting } of entries) {
        const index = Number(target.getAttribute("data-chunk"));
        if (isIntersecting) visible.add(index);
        else visible.delete(index);
      }
    }, { root: container.parentElement, rootMargin: "800px 0px" });
    for (const el of container.querySelectorAll("[data-chunk]")) observer.observe(el);
    return () => {
      observer.disconnect();
      visible.clear();
    };
  });
  $effect(() => {
    void old;
    void next;
    open = new Set();
  });
  const rows = $derived(diffRows(old, next));
  const stats = $derived(rows && diffStats(rows));
  const folded = $derived(rows ? foldRows(rows, open) : []);
  const display = $derived(split ? splitRows(folded) : folded);
  const chunks = $derived.by(() => {
    const groups = [];
    for (let i = 0; i < display.length; i += CHUNK) {
      const group = display.slice(i, i + CHUNK);
      const gaps = group.filter((r) => r.kind === "gap").length;
      groups.push({ group, gaps });
    }
    return groups;
  });
  const virtual = $derived(chunks.length > 8);
  const targetChunk = $derived(targetRow === undefined ? -1 : Math.floor(targetRow / CHUNK));

  // Ordinary diffs use the viewer's DOM search, including its mutation handling.
  export function find(query: string) {
    return virtual ? findDiffMatches(display, query) : null;
  }

  const oldLines = $derived(rows && hl ? hl.splitHighlightedLines(hl.highlight(old, lang)) : []);
  const newLines = $derived(rows && hl ? hl.splitHighlightedLines(hl.highlight(next, lang)) : []);
  const width = $derived(`${String(Math.max(oldLines.length, newLines.length)).length + 1}ch`);

  function html(lines: string[], no: number | null, text: string): string {
    if (no === null) return "";
    return lines[no - 1] ?? text.replaceAll("&", "&amp;").replaceAll("<", "&lt;");
  }
  function expand(id: number) {
    open = new Set([...open, id]);
  }
</script>

<div class="diff hljs" style:--no={width} bind:this={container}>
  <div class="stats no-find">
    {#if stats}
      <span class="add">+{stats.added}</span> <span class="del">−{stats.removed}</span>
      {#if !stats.added && !stats.removed}<span>no changes</span>{/if}
    {:else}
      Comparison timed out — diff unavailable.
    {/if}
  </div>
  {#each chunks as { group, gaps }, j (j)}
    <div data-chunk={j}>
      {#if !virtual || j === 0 || j === targetChunk || visible.has(j)}
        {#each group as r, i (i)}
          {#if r.kind === "gap"}
            <button class="gap no-find" onclick={() => expand(r.id)}>⋯ {r.count} unchanged line{r.count === 1 ? "" : "s"}</button>
          {:else if r.kind === "pair"}
            <div class="pair" data-row={j * CHUNK + i}>
              <div class="side {r.left.kind}">
                <span class="n" data-n={r.left.no ?? ""}></span><span class="t">{@html html(oldLines, r.left.no, r.left.text) || " "}</span>
              </div>
              <div class="side {r.right.kind}">
                <span class="n" data-n={r.right.no ?? ""}></span><span class="t">{@html html(newLines, r.right.no, r.right.text) || " "}</span>
              </div>
            </div>
          {:else}
            <div class="row {r.kind}" data-row={j * CHUNK + i}>
              <span class="n" data-n={r.oldNo ?? ""}></span><span class="n" data-n={r.newNo ?? ""}></span><span class="sign">{r.kind === "add" ? "+" : r.kind === "del" ? "−" : " "}</span><span class="t">{@html html(r.kind === "del" ? oldLines : newLines, r.newNo ?? r.oldNo, r.text) || " "}</span>
            </div>
          {/if}
        {/each}
      {:else}
        <div style:height="calc({group.length - gaps} * 1lh + {gaps} * var(--gap-height))"></div>
      {/if}
    </div>
  {/each}
</div>

<style>
  .diff {
    font-family: var(--mono);
    font-size: 12.5px;
    --gap-height: 24px;
    line-height: 1.55;
    padding: 0 0 24px;
    min-width: max-content;
    user-select: text;
    -webkit-user-select: text;
    background: transparent;
  }
  .stats {
    position: sticky;
    left: 0;
    padding: 6px 14px;
    font-size: 11.5px;
    color: var(--text-3);
  }
  .add {
    color: var(--green);
  }
  .del {
    color: var(--red);
  }
  .row,
  .side {
    display: flex;
    padding-right: 16px;
  }
  .pair {
    display: grid;
    grid-template-columns: 1fr 1fr;
  }
  .side {
    min-width: 0;
    overflow: hidden;
  }
  .side + .side {
    border-left: 1px solid var(--line);
  }
  .row.add,
  .side.add {
    background: color-mix(in srgb, var(--green) 13%, transparent);
  }
  .row.del,
  .side.del {
    background: color-mix(in srgb, var(--red) 12%, transparent);
  }
  .side.empty {
    background: color-mix(in srgb, var(--text) 3%, transparent);
  }
  .n {
    flex: none;
    width: calc(var(--no) + 10px);
    padding-right: 10px;
    text-align: right;
    color: var(--text-3);
    user-select: none;
    -webkit-user-select: none;
  }
  .n::before {
    content: attr(data-n);
  }
  .sign {
    flex: none;
    width: 1.5ch;
    color: var(--text-3);
    user-select: none;
    -webkit-user-select: none;
  }
  .row.add .sign {
    color: var(--green);
  }
  .row.del .sign {
    color: var(--red);
  }
  .t {
    white-space: pre;
    tab-size: 4;
  }
  .gap {
    display: block;
    width: 100%;
    height: var(--gap-height);
    padding: 0 14px;
    text-align: left;
    color: var(--accent);
    background: var(--accent-soft);
    font-family: var(--font);
    font-size: 11.5px;
  }
  .gap:hover {
    background: color-mix(in srgb, var(--accent) 20%, transparent);
  }
</style>
