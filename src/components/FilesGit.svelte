<script lang="ts">
  import { app } from "../lib/app.svelte";
  import type { GitChange } from "../lib/api";
  import type { HostFiles } from "../lib/files.svelte";
  import { fileIcon } from "../lib/filetype";
  import { baseName, tildePath } from "../lib/paths";
  import { openFile } from "../lib/fileActions";
  import Icon from "./Icon.svelte";

  let { f, host }: { f: HostFiles; host: string } = $props();

  const g = $derived(f.git);
  const groups = $derived.by(() => {
    const changes = g?.changes ?? [];
    return [
      { key: "staged", label: "Staged", items: changes.filter((c) => c.staged) },
      { key: "changes", label: "Changes", items: changes.filter((c) => c.unstaged && c.status !== "?") },
      { key: "untracked", label: "Untracked", items: changes.filter((c) => c.status === "?") },
    ].filter((x) => x.items.length);
  });
  // The checked folder differs from the one shown now.
  const stale = $derived(f.gitFor !== null && f.gitFor !== f.root);

  function open(c: GitChange) {
    openFile(host, c.path, undefined, c.status === "?" ? "file" : "changes");
  }

  function menu(e: MouseEvent, c: GitChange) {
    e.preventDefault();
    app.contextMenu = {
      x: e.clientX,
      y: e.clientY,
      title: c.rel,
      items: [
        { id: "changes", label: "Show changes", icon: "git", run: () => openFile(host, c.path, undefined, "changes") },
        { id: "open", label: "Open file", icon: "eye", run: () => openFile(host, c.path) },
        { id: "history", label: "File history", icon: "history", run: () => openFile(host, c.path, undefined, "history") },
      ],
    };
  }
</script>

<div class="git">
  {#if !g && !f.gitLoading && !f.gitError}
    <div class="intro">
      <Icon name="git" size={22} />
      <p>Git status runs only when you ask, in the folder shown in Files.</p>
      <button class="btn" disabled={!f.root} onclick={() => void f.checkGit()}>Check {f.root ? baseName(f.root) : ""}</button>
    </div>
  {:else}
    <div class="bar">
      {#if g?.root}
        <span class="branch" title={g.upstream ? `${g.branch ?? "detached"} → ${g.upstream}` : (g.branch ?? "detached HEAD")}>
          <Icon name="git" size={13} />
          <span class="bname">{g.branch ?? "detached"}</span>
          {#if g.ahead}<span class="ab" title="ahead of {g.upstream}">↑{g.ahead}</span>{/if}
          {#if g.behind}<span class="ab" title="behind {g.upstream}">↓{g.behind}</span>{/if}
        </span>
      {:else}
        <span class="branch muted">{f.gitLoading ? "Checking…" : "Not a git repository"}</span>
      {/if}
      <button class="icon-btn sm" class:spin={f.gitLoading} title="Check again{stale && f.root ? ` (in ${baseName(f.root)})` : ''}" aria-label="Check again" onclick={() => void f.checkGit()}>
        <Icon name="refresh" size={13} />
      </button>
    </div>
    {#if g?.root}
      <div class="where" title={g.root}>{tildePath(g.root, f.home)}</div>
    {/if}
    {#if stale && f.root}
      <button class="stale" onclick={() => void f.checkGit()}>Showing {baseName(f.gitFor ?? "")} · check {baseName(f.root)} instead</button>
    {/if}
    <div class="list">
      {#if f.gitError}
        <div class="note error">{f.gitError}</div>
      {:else if g?.root && !g.changes.length}
        <div class="note">No changes</div>
      {/if}
      {#each groups as grp (grp.key)}
        <div class="group">{grp.label} <span>{grp.items.length}</span></div>
        {#each grp.items as c (grp.key + c.path)}
          {@const name = baseName(c.rel)}
          <button class="row" onclick={() => open(c)} oncontextmenu={(e) => menu(e, c)} title={c.from ? `${c.from} → ${c.rel}` : c.rel}>
            <Icon name={fileIcon(name, false)} size={13} />
            <span class="name" class:del={c.status === "D"}>{name}</span>
            <span class="dir">{c.rel.slice(0, c.rel.length - name.length).replace(/\/$/, "")}</span>
            {#if c.added !== null && (c.added || c.removed)}
              <span class="num"><span class="add">+{c.added}</span> <span class="rem">−{c.removed}</span></span>
            {/if}
            <span class="st st-{c.status === '?' ? 'u' : c.status.toLowerCase()}">{c.status === "?" ? "U" : c.status}</span>
          </button>
        {/each}
      {/each}
      {#if g?.truncated}<div class="note">Showing the first 500 changes</div>{/if}
    </div>
  {/if}
</div>

<style>
  .git {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .intro {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 28px 18px;
    color: var(--text-3);
    text-align: center;
    font-size: 12.5px;
  }
  .intro p {
    margin: 0 0 8px;
  }
  .bar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 2px 8px 2px 12px;
  }
  .branch {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    font-weight: 600;
    font-size: 12.5px;
  }
  .branch.muted {
    color: var(--text-3);
    font-weight: 500;
  }
  .bname {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ab {
    flex: none;
    color: var(--text-2);
    font-size: 11.5px;
    font-weight: 500;
  }
  .where {
    flex: none;
    padding: 0 12px 4px;
    color: var(--text-3);
    font-size: 11px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    text-align: left;
  }
  .stale {
    margin: 0 8px 4px;
    padding: 4px 8px;
    border-radius: 8px;
    background: color-mix(in srgb, var(--orange) 12%, transparent);
    color: var(--orange);
    font-size: 11.5px;
    text-align: left;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 0 6px 8px;
  }
  .group {
    padding: 8px 6px 3px;
    color: var(--text-3);
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
  }
  .group span {
    font-weight: 500;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 5px;
    width: 100%;
    height: 26px;
    padding: 0 6px;
    border-radius: 7px;
    font-size: 12.5px;
    text-align: left;
    white-space: nowrap;
    color: var(--text);
  }
  .row :global(svg) {
    flex: none;
    color: var(--text-3);
  }
  .row:hover {
    background: var(--hover);
  }
  .name {
    flex: none;
    max-width: 55%;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .name.del {
    text-decoration: line-through;
  }
  .dir {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    text-align: left;
    color: var(--text-3);
    font-size: 11px;
  }
  .num {
    flex: none;
    font-family: var(--mono);
    font-size: 10.5px;
  }
  .add {
    color: var(--green);
  }
  .rem {
    color: var(--red);
  }
  .st {
    flex: none;
    width: 14px;
    text-align: center;
    font-family: var(--mono);
    font-size: 11px;
    font-weight: 700;
    color: var(--orange);
  }
  .st-a,
  .st-u {
    color: var(--green);
  }
  .st-d {
    color: var(--red);
  }
  .st-r,
  .st-c {
    color: var(--purple);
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
  .spin :global(svg) {
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
