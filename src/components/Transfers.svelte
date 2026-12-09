<script lang="ts">
  import { app, LOCAL } from "../lib/app.svelte";
  import { formatSize } from "../lib/filetype";
  import { baseName, tildePath } from "../lib/paths";
  import Icon from "./Icon.svelte";

  const list = $derived(app.files.transfers);
</script>

{#if list.length}
  <div class="transfers">
    {#each list as t (t.id)}
      {@const pct = t.total ? Math.min(100, (t.done / t.total) * 100) : t.state === "done" ? 100 : 0}
      <div class="tr" class:error={t.state === "error"} class:done={t.state === "done"}>
        <Icon name={t.dir === "up" ? "upload" : "download"} size={13} />
        <div class="body">
          <div class="line">
            <span class="label" title={t.label}>{t.label}</span>
            <span class="meta">
              {#if t.state === "running"}
                {t.total ? `${formatSize(t.done)} / ${formatSize(t.total)}` : "starting…"}
              {:else if t.state === "done"}
                done
              {:else if t.state === "cancelled"}
                cancelled
              {/if}
            </span>
          </div>
          {#if t.state === "error"}
            <div class="err" title={t.error}>{t.error}</div>
          {:else}
            <div class="bar"><span style:width="{pct}%"></span></div>
            <div class="sub" title={t.target}>
              {t.dir === "up" ? `to ${t.host === LOCAL ? "" : `${t.host}:`}${tildePath(t.target, app.files.of(t.host).home)}` : `into ${t.target}`}
              {#if t.state === "running" && t.file && t.file !== t.label}· {baseName(t.file)}{/if}
            </div>
          {/if}
        </div>
        {#if t.state === "running"}
          <button class="icon-btn sm" title="Cancel" aria-label="Cancel" onclick={() => app.files.cancelTransfer(t.id)}><Icon name="close" size={12} /></button>
        {:else}
          <button class="icon-btn sm" title="Dismiss" aria-label="Dismiss" onclick={() => app.files.dismiss(t.id)}><Icon name="close" size={12} /></button>
        {/if}
      </div>
    {/each}
  </div>
{/if}

<style>
  .transfers {
    flex: none;
    max-height: 40%;
    overflow: auto;
    display: flex;
    flex-direction: column;
    gap: 2px;
    padding: 6px;
    border-top: 1px solid var(--line);
  }
  .tr {
    display: flex;
    align-items: flex-start;
    gap: 7px;
    padding: 5px 4px 5px 8px;
    border-radius: 9px;
    color: var(--text-2);
  }
  .tr > :global(svg) {
    flex: none;
    margin-top: 2px;
  }
  .tr.done > :global(svg) {
    color: var(--green);
  }
  .tr.error > :global(svg) {
    color: var(--red);
  }
  .body {
    flex: 1;
    min-width: 0;
  }
  .line {
    display: flex;
    gap: 6px;
    font-size: 12px;
  }
  .label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
    font-weight: 550;
  }
  .meta {
    flex: none;
    color: var(--text-3);
    font-size: 11px;
  }
  .bar {
    height: 3px;
    margin: 4px 0 3px;
    border-radius: 2px;
    background: var(--hover);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width 0.2s;
  }
  .tr.done .bar span {
    background: var(--green);
  }
  .sub,
  .err {
    font-size: 11px;
    color: var(--text-3);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .err {
    color: var(--red);
    white-space: normal;
    word-break: break-word;
  }
</style>
