<script lang="ts">
  import { app, LOCAL } from "../lib/app.svelte";
  import { formatSize } from "../lib/filetype";
  import { baseName, splitDisplayPath, tildePath } from "../lib/paths";
  import Icon from "./Icon.svelte";

  const list = $derived(app.files.transfers);

  async function openTarget(host: string, dir: string) {
    if (app.selected !== host) app.selectHost(host);
    const f = app.files.of(host);
    f.view = "files";
    f.setQuery("");
    if (!f.isUnderRoot(dir)) {
      await f.setRoot(dir);
    } else if (dir !== f.root) {
      // Reveal expands and loads the ancestors; also open the destination itself.
      await app.revealInFiles(host, dir);
      if (!f.error && !f.openDirs.has(dir)) f.toggleDir(dir, true);
      return;
    }
    app.files.revealTarget = { host, path: dir, seq: (app.files.revealTarget?.seq ?? 0) + 1 };
  }
</script>

{#if list.length}
  <div class="transfers">
    {#each list as t (t.id)}
      {@const pct = t.total ? Math.min(100, (t.done / t.total) * 100) : t.state === "done" ? 100 : 0}
      {@const displayTarget = t.dir === "up" ? tildePath(t.target, app.files.of(t.host).home) : t.target}
      {@const parts = splitDisplayPath(displayTarget)}
      {@const hostPrefix = t.dir === "up" && t.host !== LOCAL ? `${t.host}:` : ""}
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
            <div class="sub">
              {#if t.dir === "up"}
                <button
                  class="dest-btn"
                  title={`Open ${hostPrefix}${displayTarget}`}
                  onclick={() => openTarget(t.host, t.target)}
                >
                  <span class="dest-tag">to</span>
                  <span class="dest-path">
                    {#if hostPrefix || parts.prefix}<span class="path-prefix">{hostPrefix}{parts.prefix}</span>{/if}<span class="path-leaf">{parts.leaf}</span>
                  </span>
                </button>
              {:else}
                <span class="dest-static" title={t.target}>
                  <span class="dest-tag">into</span>
                  <span class="dest-path">
                    {#if parts.prefix}<span class="path-prefix">{parts.prefix}</span>{/if}<span class="path-leaf">{parts.leaf}</span>
                  </span>
                </span>
              {/if}
              {#if t.state === "running" && t.file && t.file !== t.label}
                <span class="cur-file" title={t.file}>· {baseName(t.file)}</span>
              {/if}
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
  }
  .sub {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
  }
  .dest-btn,
  .dest-static {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 3px;
    padding: 0;
    text-align: left;
    color: var(--text-3);
    font-size: 11px;
  }
  .dest-btn {
    cursor: pointer;
    border-radius: 4px;
  }
  .dest-btn:hover {
    color: var(--accent);
  }
  .dest-btn:hover .path-leaf {
    color: var(--accent);
    text-decoration: underline;
  }
  .dest-tag {
    flex: none;
  }
  .dest-path {
    flex: 1;
    min-width: 0;
    display: flex;
    font-family: var(--mono);
    font-size: 10.5px;
  }
  .path-prefix {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .path-leaf {
    flex: none;
    white-space: nowrap;
    color: var(--text-2);
    font-weight: 550;
  }
  .cur-file {
    flex: 0 1 auto;
    min-width: 0;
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
