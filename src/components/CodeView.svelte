<script lang="ts">
  import { tick } from "svelte";

  /** Highlighted HTML per line. */
  let { lines, wrap = false, line = null, showNumbers = true }: { lines: string[]; wrap?: boolean; line?: number | null; showNumbers?: boolean } = $props();

  const CHUNK = 200;
  const chunks = $derived.by(() => {
    const out: string[] = [];
    for (let i = 0; i < lines.length; i += CHUNK) {
      let html = "";
      const end = Math.min(lines.length, i + CHUNK);
      for (let k = i; k < end; k++) {
        const num = showNumbers ? `<span class="n" data-n="${k + 1}"></span>` : `<span class="n tail"></span>`;
        html += `<div class="l" data-line="${k + 1}">${num}<span class="t">${lines[k] || " "}</span></div>`;
      }
      out.push(html);
    }
    return out;
  });
  const gutter = $derived(showNumbers ? `${String(lines.length).length + 1}ch` : "1ch");

  let el: HTMLDivElement | undefined = $state();

  // Jump to (and flash) a line.
  $effect(() => {
    const n = line;
    void chunks;
    if (!n || !el) return;
    void tick().then(() => {
      const row = el?.querySelector<HTMLElement>(`.l[data-line="${n}"]`);
      if (!row) return;
      row.scrollIntoView({ block: "center" });
      row.classList.remove("flash");
      void row.offsetWidth;
      row.classList.add("flash");
    });
  });
</script>

<div class="code hljs" class:wrap bind:this={el} style:--gutter={gutter}>
  {#each chunks as c, i (i)}
    <div class="chunk">{@html c}</div>
  {/each}
</div>

<style>
  .code {
    font-family: var(--mono);
    font-size: 12.5px;
    line-height: 1.55;
    padding: 8px 0 24px;
    min-width: max-content;
    user-select: text;
    -webkit-user-select: text;
    cursor: text;
    background: transparent;
  }
  .code.wrap {
    min-width: 0;
  }
  .chunk {
    content-visibility: auto;
    contain-intrinsic-size: auto 6200px;
  }
  .code :global(.l) {
    display: flex;
    padding-right: 16px;
  }
  .code :global(.l.flash) {
    animation: flash 1.6s ease-out;
  }
  .code :global(.n) {
    flex: none;
    position: sticky;
    left: 0;
    width: calc(var(--gutter) + 14px);
    padding-right: 14px;
    text-align: right;
    color: var(--text-3);
    background: var(--term-bg);
    user-select: none;
    -webkit-user-select: none;
  }
  .code :global(.n::before) {
    content: attr(data-n);
  }
  .code :global(.t) {
    white-space: pre;
    tab-size: 4;
  }
  .code.wrap :global(.t) {
    flex: 1;
    min-width: 0;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  @keyframes flash {
    0%,
    40% {
      background: color-mix(in srgb, var(--orange) 22%, transparent);
    }
  }
</style>
