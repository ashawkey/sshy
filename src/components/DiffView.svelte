<script lang="ts">
  import { diffRows, diffStats, foldRows, splitRows, type DiffRow } from "../lib/diff";

  type Hl = typeof import("../lib/highlight");
  let {
    old,
    new: next,
    lang,
    hl,
    split = false,
  }: { old: string; new: string; lang: string | null; hl: Hl; split?: boolean } = $props();

  let open = $state<Set<number>>(new Set());
  $effect(() => {
    void old;
    void next;
    open = new Set();
  });
  const rows = $derived(diffRows(old, next));
  const stats = $derived(diffStats(rows));
  const folded = $derived(foldRows(rows, open));
  const sides = $derived(split ? splitRows(folded) : []);
  const oldLines = $derived(hl.splitHighlightedLines(hl.highlight(old, lang)));
  const newLines = $derived(hl.splitHighlightedLines(hl.highlight(next, lang)));
  const width = $derived(`${String(Math.max(oldLines.length, newLines.length)).length + 1}ch`);

  function html(r: Extract<DiffRow, { text: string }>): string {
    const l = r.kind === "del" ? oldLines[(r.oldNo ?? 1) - 1] : newLines[(r.newNo ?? 1) - 1];
    return l ?? hl.escapeHtml(r.text);
  }
  function sideHtml(kind: string, no: number | null): string {
    if (no === null) return "";
    return (kind === "del" ? oldLines[no - 1] : newLines[no - 1]) ?? "";
  }
  function expand(id: number) {
    open = new Set([...open, id]);
  }
</script>

<div class="diff hljs" style:--no={width}>
  <div class="stats no-find">
    <span class="add">+{stats.added}</span> <span class="del">−{stats.removed}</span>
    {#if !stats.added && !stats.removed}<span>no changes</span>{/if}
  </div>
  {#if split}
    {#each sides as r, i (i)}
      {#if r.kind === "gap"}
        <button class="gap no-find" onclick={() => expand(r.id)}>⋯ {r.count} unchanged line{r.count === 1 ? "" : "s"}</button>
      {:else}
        <div class="pair">
          <div class="side {r.left.kind}">
            <span class="n" data-n={r.left.no ?? ""}></span><span class="t">{@html sideHtml(r.left.kind === "same" ? "del" : r.left.kind, r.left.no) || " "}</span>
          </div>
          <div class="side {r.right.kind}">
            <span class="n" data-n={r.right.no ?? ""}></span><span class="t">{@html sideHtml(r.right.kind === "same" ? "add" : r.right.kind, r.right.no) || " "}</span>
          </div>
        </div>
      {/if}
    {/each}
  {:else}
    {#each folded as r, i (i)}
      {#if r.kind === "gap"}
        <button class="gap no-find" onclick={() => expand(r.id)}>⋯ {r.count} unchanged line{r.count === 1 ? "" : "s"}</button>
      {:else}
        <div class="row {r.kind}">
          <span class="n" data-n={r.oldNo ?? ""}></span><span class="n" data-n={r.newNo ?? ""}></span><span class="sign">{r.kind === "add" ? "+" : r.kind === "del" ? "−" : " "}</span><span class="t">{@html html(r) || " "}</span>
        </div>
      {/if}
    {/each}
  {/if}
</div>

<style>
  .diff {
    font-family: var(--mono);
    font-size: 12.5px;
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
    padding: 3px 14px;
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
