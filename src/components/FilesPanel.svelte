<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { getCurrentWebview } from "@tauri-apps/api/webview";
  import { app, LOCAL } from "../lib/app.svelte";
  import { files as filesApi, type FileEntry } from "../lib/api";
  import { errText, sortEntries, type FilesView, type HostFiles, type SortKey } from "../lib/files.svelte";
  import { normalizePath } from "../lib/filelinks";
  import { fileIcon, formatSize, formatTime } from "../lib/filetype";
  import { markRuns } from "../lib/fuzzy";
  import {
    baseName,
    dragClientPoint,
    dropFolderLabel,
    isWindowsPath,
    joinPath,
    parentPath,
    pathCrumbs,
    relativeTo,
    resolveWorkdir,
    splitDisplayPath,
    tildePath,
  } from "../lib/paths";
  import { entryMenu, openFile, upload } from "../lib/fileActions";
  import Icon from "./Icon.svelte";
  import FilesSearch from "./FilesSearch.svelte";
  import FilesGit from "./FilesGit.svelte";
  import Transfers from "./Transfers.svelte";

  const host = $derived(app.selected);
  const f = $derived(app.files.of(host));
  const mac = $derived(app.platform === "macos");
  const mod = $derived(mac ? "⌘" : "Ctrl+Shift+");
  const terminalDir = $derived(f.home ? resolveWorkdir(app.focusedWorkdir(), f.home) : null);
  const gitView = $derived(f.view === "git");
  const jumpToTerminal = $derived(
    !!(!gitView && f.root && terminalDir && !f.error && normalizePath(f.root) !== normalizePath(terminalDir)),
  );
  const refreshLabel = $derived(
    gitView ? "Refresh Git status" : jumpToTerminal ? "Go to the terminal's directory and refresh" : "Refresh current folder",
  );

  function refreshPanel() {
    if (gitView && f.root && !f.error) return f.checkGit();
    if (jumpToTerminal) return app.syncFilesToTerminal();
    return f.refresh(app.focusedWorkdir());
  }

  // The file panel is open on this host: connect (once per host; retries on host switch after an error).
  $effect(() => {
    if (!app.files.open) return;
    const hf = f;
    void hf.start(untrack(() => app.focusedWorkdir()));
  });

  type Row =
    | { kind: "entry"; entry: FileEntry; depth: number; index: number }
    | { kind: "note"; depth: number; dir: string; text: string; error?: boolean; key: string }
    | { kind: "mkdir"; depth: number; dir: string };

  // Expose only the reveal chain, without changing the hidden-files preference.
  const revealed = $derived.by(() => {
    const target = app.files.revealTarget;
    return target?.host === host && f.selection.has(target.path) ? target.path : null;
  });

  const rows = $derived.by<Row[]>(() => {
    const out: Row[] = [];
    const root = f.root;
    if (!root) return out;
    const hidden = app.files.showHidden;
    const sort = app.files.sort;
    const mk = app.files.mkdir;
    let index = 0;
    const walk = (dir: string, depth: number) => {
      if (mk && mk.host === host && mk.dir === dir) out.push({ kind: "mkdir", depth, dir });
      const st = f.listings[dir];
      if (!st) return;
      if (st.error) {
        out.push({ kind: "note", depth, dir, text: st.error, error: true, key: `err:${dir}` });
        return;
      }
      if (!st.listing) {
        if (st.loading) out.push({ kind: "note", depth, dir, text: "Loading…", key: `ld:${dir}` });
        return;
      }
      const start = index;
      for (const e of sortEntries(st.listing.entries, sort)) {
        if (!hidden && e.hidden && (!revealed || relativeTo(e.path, revealed) === null)) continue;
        out.push({ kind: "entry", entry: e, depth, index: index++ });
        if (e.dir && f.openDirs.has(e.path)) walk(e.path, depth + 1);
      }
      if (index === start && depth > 0) out.push({ kind: "note", depth, dir, text: "Empty folder", key: `em:${dir}` });
      if (st.listing.truncated) out.push({ kind: "note", depth, dir, text: "Showing the first 2000 entries", key: `tr:${dir}` });
    };
    walk(root, 0);
    return out;
  });

  const entryRows = $derived(rows.filter((r): r is Extract<Row, { kind: "entry" }> => r.kind === "entry"));
  const order = $derived(entryRows.map((r) => r.entry.path));
  const visible = $derived(new Set(order));
  // Keep the count, range anchor and context menu in sync after collapsing or filtering.
  $effect(() => {
    if (f.view !== "files" || f.query.trim() || (!f.selection.size && !f.anchor)) return;
    const selected = [...f.selection].filter((p) => visible.has(p));
    if (selected.length !== f.selection.size) f.selection = new Set(selected);
    if (f.anchor && !visible.has(f.anchor)) f.anchor = null;
  });
  const rootListing = $derived(f.root ? f.listings[f.root]?.listing ?? null : null);
  const rootParent = $derived(rootListing?.parent ?? (f.root ? parentPath(f.root) : null));
  // Under home the trail starts at "~". Fall back to path-derived crumbs while loading or on error so navigation stays available.
  const crumbs = $derived.by(() => {
    const all = rootListing?.crumbs ?? (f.root ? pathCrumbs(f.root) : []);
    const h = all.findIndex((c) => c.path === f.home);
    return h > 0 ? all.slice(h) : all;
  });
  let trailEl: HTMLDivElement | undefined = $state();
  // Keep the deepest folder in view.
  $effect(() => {
    void crumbs;
    void tick().then(() => trailEl && (trailEl.scrollLeft = trailEl.scrollWidth));
  });

  let listEl: HTMLDivElement | undefined = $state();
  let findEl: HTMLInputElement | undefined = $state();
  let dropDir = $state<string | null>(null);
  let dragPaths = $state<string[]>([]);
  let editingPath = $state(false);
  let pathDraft = $state("");
  let pathBusy = $state(false);

  const recentUpload = $derived(app.files.recentUpload?.host === host ? app.files.recentUpload : null);
  const dropInfo = $derived.by(() => {
    if (!dropDir) return null;
    const action = host === LOCAL ? "Copy" : "Upload";
    const items = dragPaths.length === 1 ? baseName(dragPaths[0]) : dragPaths.length > 1 ? `${dragPaths.length} items` : "";
    const label = dropFolderLabel(dropDir, f.root, f.home);
    return {
      action,
      items,
      parts: splitDisplayPath(label, isWindowsPath(dropDir)),
      full: tildePath(dropDir, f.home),
    };
  });

  // Mod+P focuses the find box.
  $effect(() => {
    if (!app.files.focusFind || !findEl) return;
    app.files.focusFind = 0;
    findEl.focus();
    findEl.select();
  });

  // Scroll the target row into view after Reveal in Files.
  let seenReveal = 0;
  $effect(() => {
    const rt = app.files.revealTarget;
    if (!rt || rt.host !== host || rt.seq === seenReveal) return;
    seenReveal = rt.seq;
    void tick().then(() => {
      if (rt.path === f.root && listEl) listEl.scrollTop = 0;
      const el = listEl?.querySelector<HTMLElement>(`.row[data-path="${CSS.escape(rt.path)}"]`);
      el?.scrollIntoView({ block: "nearest" });
    });
  });

  // Scroll the first newly uploaded item into view.
  let seenUpload = 0;
  $effect(() => {
    const ru = recentUpload;
    if (!ru || ru.seq === seenUpload) return;
    seenUpload = ru.seq;
    const first = ru.paths.values().next().value ?? ru.dir;
    void tick().then(() => {
      const el = listEl?.querySelector<HTMLElement>(`.row[data-path="${CSS.escape(first)}"]`);
      el?.scrollIntoView({ block: "nearest" });
    });
  });

  // Reset transient UI state when switching hosts.
  $effect(() => {
    void host;
    editingPath = false;
    pathBusy = false;
    clearDragState();
    mkdirName = "";
    if (listEl) listEl.scrollTop = 0;
  });

  function startPathEdit() {
    if (!f.root) return;
    pathDraft = tildePath(f.root, f.home);
    editingPath = true;
  }

  function cancelPathEdit() {
    if (pathBusy) return;
    editingPath = false;
  }

  function selectOnMount(el: HTMLInputElement) {
    el.focus();
    el.select();
  }

  async function submitPath(inputEl?: HTMLInputElement) {
    const raw = pathDraft.trim();
    if (!raw) {
      editingPath = false;
      return;
    }
    const targetHost = host;
    const targetF = f;
    const windows = host === LOCAL && app.platform === "windows";
    const target =
      raw === "~" || raw.startsWith("~/") || raw.startsWith("/") || (windows && (raw.startsWith("~\\") || isWindowsPath(raw)))
        ? raw
        : targetF.root
          ? joinPath(targetF.root, raw)
          : raw;
    pathBusy = true;
    try {
      const st = await filesApi.stat(targetHost, target);
      if (targetHost !== host) return;
      if (!st) {
        app.showToast(`Path not found: ${raw}`);
        inputEl?.focus();
        inputEl?.select();
        return;
      }
      editingPath = false;
      if (st.dir) {
        await targetF.setRoot(st.path);
      } else {
        openFile(targetHost, st.path);
        void app.revealInFiles(targetHost, st.path);
      }
    } catch (e) {
      if (targetHost !== host) return;
      app.showToast(errText(e));
      inputEl?.focus();
    } finally {
      if (targetHost === host) pathBusy = false;
    }
  }

  function onPathKey(e: KeyboardEvent) {
    if (e.key === "Enter") {
      e.preventDefault();
      void submitPath(e.currentTarget as HTMLInputElement);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      editingPath = false;
    }
  }

  function setView(v: FilesView) {
    f.view = v;
  }

  function clickEntry(e: MouseEvent, entry: FileEntry) {
    if (e.metaKey || e.ctrlKey) return f.select(entry.path, "toggle", order);
    if (e.shiftKey) return f.select(entry.path, "range", order);
    f.select(entry.path, "single", order);
    if (entry.dir) f.toggleDir(entry.path);
    else openFile(host, entry.path);
  }

  function menuFor(e: MouseEvent, entry: FileEntry) {
    e.preventDefault();
    if (!f.selection.has(entry.path)) f.select(entry.path, "single", order);
    const selected = entryRows.filter((r) => f.selection.has(r.entry.path)).map((r) => r.entry);
    app.contextMenu = { x: e.clientX, y: e.clientY, title: selected.length > 1 ? `${selected.length} items` : entry.name, items: entryMenu(host, entry, selected) };
  }

  function rootMenu(e: MouseEvent) {
    if (!f.root || (e.target as HTMLElement).closest(".row")) return;
    e.preventDefault();
    const root = f.root;
    const entry: FileEntry = { name: baseName(root), path: root, dir: true, size: 0, mtime: 0, hidden: false, symlink: false };
    app.contextMenu = { x: e.clientX, y: e.clientY, title: tildePath(root, f.home), items: entryMenu(host, entry, []).filter((i) => i.id !== "root") };
  }

  function focusRow(i: number) {
    const btns = listEl?.querySelectorAll<HTMLButtonElement>("button.row");
    if (!btns?.length) return;
    btns[Math.max(0, Math.min(btns.length - 1, i))]?.focus();
  }

  function onRowKey(e: KeyboardEvent, entry: FileEntry, i: number, depth: number) {
    const k = e.key;
    if (k === "ArrowDown") focusRow(i + 1);
    else if (k === "ArrowUp") focusRow(i - 1);
    else if (k === "Home") focusRow(0);
    else if (k === "End") focusRow(entryRows.length - 1);
    else if (k === "ArrowRight" && entry.dir) {
      if (!f.openDirs.has(entry.path)) f.toggleDir(entry.path, true);
      else focusRow(i + 1);
    } else if (k === "ArrowLeft") {
      if (entry.dir && f.openDirs.has(entry.path)) f.toggleDir(entry.path, false);
      else if (depth > 0) {
        const parent = parentPath(entry.path);
        const pi = entryRows.findIndex((r) => r.entry.path === parent);
        if (pi >= 0) focusRow(pi);
      }
    } else if (k === "Escape") {
      f.clearSelection();
      return;
    } else return;
    e.preventDefault();
  }

  function onFindKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      f.setQuery("");
      app.restoreFocus();
    } else if (e.key === "Enter" && f.hits[0]) {
      openHit(f.hits[0].path);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      listEl?.querySelector<HTMLButtonElement>(".row")?.focus();
    }
  }

  function openHit(rel: string) {
    if (!f.root) return;
    openFile(host, joinPath(f.root, rel.replace(/\//g, host === LOCAL && app.platform === "windows" ? "\\" : "/")));
  }

  function onHitKey(e: KeyboardEvent, i: number) {
    if (e.key === "ArrowDown") focusRow(i + 1);
    else if (e.key === "ArrowUp") {
      if (i === 0) findEl?.focus();
      else focusRow(i - 1);
    } else return;
    e.preventDefault();
  }

  let mkdirName = $state("");
  function mkdirKey(e: KeyboardEvent) {
    if (e.key === "Enter") void submitMkdir();
    else if (e.key === "Escape") app.files.mkdir = null;
  }
  async function submitMkdir() {
    const name = mkdirName;
    mkdirName = "";
    try {
      await app.files.finishMkdir(name);
    } catch (err) {
      app.showToast(String(err));
    }
  }
  function focusOnMount(el: HTMLInputElement) {
    el.focus();
  }

  const SORTS: { key: SortKey; label: string }[] = [
    { key: "name", label: "Name" },
    { key: "mtime", label: "Modified" },
    { key: "size", label: "Size" },
  ];
  function sortMenu(e: MouseEvent) {
    const r = (e.currentTarget as HTMLElement).getBoundingClientRect();
    app.contextMenu = {
      x: r.left,
      y: r.bottom + 4,
      title: "Sort by",
      items: [
        ...SORTS.map((s) => ({ id: s.key, label: (app.files.sort === s.key ? "✓ " : "   ") + s.label, icon: "sort", run: () => app.files.setSort(s.key) })),
        { id: "hidden", label: app.files.showHidden ? "Hide hidden files" : "Show hidden files", icon: app.files.showHidden ? "eyeOff" : "eye", sep: true, run: () => app.files.setHidden(!app.files.showHidden) },
      ],
    };
  }

  // Files dragged in from the OS: upload into the folder row, containing subfolder, breadcrumb, or root.
  const SPRING_EXPAND_MS = 650;
  let expandTimer: ReturnType<typeof setTimeout> | null = null;
  let expandDir: string | null = null;

  function cancelSpringExpand() {
    if (expandTimer) clearTimeout(expandTimer);
    expandTimer = null;
    expandDir = null;
  }

  function clearDragState() {
    dropDir = null;
    dragPaths = [];
    cancelSpringExpand();
  }

  function scheduleSpringExpand(folderRow: string | null, hf: HostFiles) {
    if (!folderRow || hf.openDirs.has(folderRow)) {
      cancelSpringExpand();
      return;
    }
    if (expandDir === folderRow) return;
    cancelSpringExpand();
    expandDir = folderRow;
    expandTimer = setTimeout(() => {
      expandTimer = null;
      const target = expandDir;
      expandDir = null;
      if (target && dropDir === target && !hf.openDirs.has(target)) hf.toggleDir(target, true);
    }, SPRING_EXPAND_MS);
  }

  function hitDropTarget(x: number, y: number, hf: HostFiles): { dir: string | null; folderRow: string | null } {
    if (!hf.root) return { dir: null, folderRow: null };
    const pt = dragClientPoint(x, y, app.platform, window.devicePixelRatio || 1);
    const el = document.elementFromPoint(pt.x, pt.y) as HTMLElement | null;
    const zone = el?.closest<HTMLElement>("[data-drop-dir]");
    if (!zone) return { dir: null, folderRow: null };
    const dir = zone.dataset.dropDir || hf.root;
    const folderRow = el?.closest<HTMLElement>("[data-drop-folder]")?.dataset.dropFolder ?? null;
    return { dir, folderRow };
  }

  onMount(() => {
    let un: (() => void) | undefined;
    let disposed = false;
    void getCurrentWebview()
      .onDragDropEvent((ev) => {
        const p = ev.payload;
        if (p.type === "leave") {
          clearDragState();
          return;
        }
        if (!app.files.open || f.view !== "files" || !f.root) {
          clearDragState();
          return;
        }
        if (p.type === "enter") {
          dragPaths = p.paths;
          const hit = hitDropTarget(p.position.x, p.position.y, f);
          dropDir = hit.dir;
          scheduleSpringExpand(hit.folderRow, f);
        } else if (p.type === "over") {
          const hit = hitDropTarget(p.position.x, p.position.y, f);
          dropDir = hit.dir;
          scheduleSpringExpand(hit.folderRow, f);
        } else if (p.type === "drop") {
          const hit = hitDropTarget(p.position.x, p.position.y, f);
          clearDragState();
          if (hit.dir && p.paths.length) void upload(host, hit.dir, p.paths);
        }
      })
      .then((u) => (disposed ? u() : (un = u)))
      .catch(() => {});
    return () => {
      disposed = true;
      clearDragState();
      un?.();
    };
  });
</script>

<aside class="files glass" aria-label="Files">
  <div class="head">
    <div class="views" role="tablist">
      {#each [["files", "files", "Files"], ["search", "search", "Search"], ["git", "git", "Git"]] as [v, icon, label] (v)}
        <button
          class="view"
          class:active={f.view === v}
          role="tab"
          aria-selected={f.view === v}
          title={label}
          onclick={() => setView(v as FilesView)}
        >
          <Icon name={icon} size={14} />
          <span>{label}</span>
        </button>
      {/each}
    </div>
    <div class="actions">
      <button
        class="icon-btn sm"
        class:directory-mismatch={jumpToTerminal}
        title={jumpToTerminal ? `${refreshLabel} (${mod}J)` : refreshLabel}
        aria-label={refreshLabel}
        disabled={gitView && f.gitLoading}
        onclick={() => void refreshPanel()}
      >
        <Icon name={jumpToTerminal ? "target" : "refresh"} size={14} />
      </button>
      <button class="icon-btn sm" title="Close ({mod}O)" aria-label="Close file panel" onclick={() => app.toggleFiles(false)}>
        <Icon name="close" size={14} />
      </button>
    </div>
  </div>

  {#if f.error}
    <div class="state error">
      <p>{f.error}</p>
      <button class="btn" onclick={() => f.retry(app.focusedWorkdir())}>Retry</button>
    </div>
  {:else if (f.starting || !f.root) && !rootListing}
    <div class="state">Connecting to {host === LOCAL ? "this computer" : host}…</div>
  {:else if f.view === "search"}
    {#key host}<FilesSearch {f} {host} />{/key}
  {:else if f.view === "git"}
    <FilesGit {f} {host} />
  {:else}
    <div class="crumbs" title={f.root ?? ""}>
      <button class="icon-btn sm" title="Parent folder" aria-label="Parent folder" disabled={!rootParent} onclick={() => rootParent && void f.setRoot(rootParent)}>
        <Icon name="up" size={13} />
      </button>
      {#if editingPath}
        <input
          class="path-input"
          bind:value={pathDraft}
          onkeydown={onPathKey}
          onblur={cancelPathEdit}
          placeholder="Path (~/… or /…)"
          aria-label="Go to path"
          spellcheck="false"
          disabled={pathBusy}
          use:selectOnMount
        />
      {:else}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div
          class="trail"
          bind:this={trailEl}
          onclick={(e) => !(e.target as HTMLElement).closest(".crumb") && startPathEdit()}
          ondblclick={startPathEdit}
        >
          {#each crumbs as c, i (c.path)}
            {#if i > 0 && crumbs[i - 1].label !== "/"}<span class="sep">/</span>{/if}
            <button
              class="crumb"
              class:drop={dropDir === c.path}
              data-drop-dir={c.path}
              onclick={() => void f.setRoot(c.path)}
              title={c.path}>{f.home && c.path === f.home ? "~" : c.label}</button
            >
          {/each}
        </div>
        <button class="icon-btn sm" title="Go to path" aria-label="Go to path" disabled={!f.root} onclick={startPathEdit}>
          <Icon name="edit" size={12} />
        </button>
      {/if}
      <button class="icon-btn sm" title="Sort and hidden files" aria-label="Sort and hidden files" onclick={sortMenu}>
        <Icon name="sort" size={13} />
      </button>
    </div>
    <div class="find">
      <Icon name="search" size={13} />
      <input
        bind:this={findEl}
        placeholder="Find file ({mod}P)"
        spellcheck="false"
        value={f.query}
        oninput={(e) => f.setQuery(e.currentTarget.value)}
        onkeydown={onFindKey}
      />
      {#if f.query}
        <button class="icon-btn sm" aria-label="Clear" onclick={() => f.setQuery("")}><Icon name="close" size={12} /></button>
      {/if}
    </div>

    <div class="list-wrap">
      {#if f.query.trim()}
        <div
          class="list"
          class:drop={dropDir !== null && dropDir === f.root}
          bind:this={listEl}
          data-drop-dir={f.root ?? ""}
        >
          {#if f.indexError}
            <div class="note error">{f.indexError}</div>
          {:else if f.indexing && !f.hits.length}
            <div class="note">Indexing files…</div>
          {:else if !f.hits.length}
            <div class="note">No matching files</div>
          {/if}
          {#each f.hits as h, i (h.path)}
            {@const name = baseName(h.path)}
            {@const nameAt = h.path.length - name.length}
            <button class="row hit" onclick={() => openHit(h.path)} onkeydown={(e) => onHitKey(e, i)} title={h.path}>
              <Icon name={fileIcon(name, false)} size={14} />
              <span class="name">
                {#each markRuns(name, h.positions.filter((p) => p >= nameAt).map((p) => p - nameAt)) as r, j (j)}{#if r.hit}<mark>{r.text}</mark>{:else}{r.text}{/if}{/each}
              </span>
              <span class="dir">{h.path.slice(0, nameAt).replace(/\/$/, "")}</span>
            </button>
          {/each}
          {#if f.indexTruncated && f.hits.length}
            <div class="note">Only the first 200,000 files are indexed</div>
          {/if}
        </div>
      {:else}
        <!-- svelte-ignore a11y_no_static_element_interactions -->
        <div
          class="list tree"
          class:drop={dropDir !== null && dropDir === f.root}
          bind:this={listEl}
          data-drop-dir={f.root ?? ""}
          oncontextmenu={rootMenu}
          role="tree"
          tabindex="-1"
        >
          {#each rows as r, i (r.kind === "entry" ? r.entry.path : r.kind === "mkdir" ? `mk:${r.dir}` : r.key)}
            {#if r.kind === "entry"}
              {@const e = r.entry}
              {@const mark = f.gitMark(e.path)}
              {@const rowDropDir = e.dir ? e.path : (parentPath(e.path) ?? f.root ?? "")}
              {@const isDropFolder = e.dir && dropDir === e.path}
              {@const isDropChild = !e.dir && dropDir !== null && dropDir !== f.root && rowDropDir === dropDir}
              {@const isUploaded = recentUpload !== null && recentUpload.paths.has(e.path)}
              <button
                class="row"
                class:selected={f.selection.has(e.path)}
                class:hidden-file={e.hidden}
                class:drop={isDropFolder}
                class:drop-child={isDropChild}
                class:uploaded={isUploaded}
                style:--depth={r.depth}
                role="treeitem"
                aria-selected={f.selection.has(e.path)}
                aria-expanded={e.dir ? f.openDirs.has(e.path) : undefined}
                data-path={e.path}
                data-drop-dir={rowDropDir}
                data-drop-folder={e.dir ? e.path : undefined}
                title={`${e.name}${e.symlink ? " (link)" : ""}${e.dir ? "" : `\n${formatSize(e.size)}`}${e.mtime ? ` · ${formatTime(e.mtime)}` : ""}`}
                onclick={(ev) => clickEntry(ev, e)}
                oncontextmenu={(ev) => menuFor(ev, e)}
                onkeydown={(ev) => onRowKey(ev, e, r.index, r.depth)}
                ondblclick={() => e.dir && void f.setRoot(e.path)}
              >
                <span class="chev">
                  {#if e.dir}<Icon name={f.openDirs.has(e.path) ? "chevronDown" : "chevronRight"} size={12} />{/if}
                </span>
                <span class="ico" class:dir={e.dir}><Icon name={e.dir && f.openDirs.has(e.path) ? "folderOpen" : fileIcon(e.name, e.dir)} size={14} /></span>
                <span class="name" class:git-changed={mark !== null} class:git-new={mark === "?" || mark === "A"} class:git-del={mark === "D"}>{e.name}</span>
                {#if e.symlink}<span class="link">↪</span>{/if}
                {#if isDropFolder}
                  <span class="drop-pill"><Icon name="upload" size={11} /><span>Drop</span></span>
                {:else if mark}
                  <span class="mark" class:git-new={mark === "?" || mark === "A"} class:git-del={mark === "D"}>{mark === "?" ? "U" : mark}</span>
                {:else if e.dir && f.gitDirty(e.path)}
                  <span class="dirty"></span>
                {:else if !e.dir}
                  <span class="size">{formatSize(e.size)}</span>
                {/if}
              </button>
            {:else if r.kind === "mkdir"}
              <div class="row mk" style:--depth={r.depth} data-drop-dir={r.dir}>
                <span class="chev"></span>
                <span class="ico dir"><Icon name="folderPlus" size={14} /></span>
                <input
                  class="mk-input"
                  placeholder="Folder name"
                  bind:value={mkdirName}
                  onkeydown={mkdirKey}
                  onblur={() => (app.files.mkdir = null)}
                  use:focusOnMount
                />
              </div>
            {:else}
              <div
                class="note"
                class:error={r.error}
                class:drop-child={dropDir !== null && dropDir !== f.root && r.dir === dropDir}
                style:--depth={r.depth}
                data-drop-dir={r.dir}
              >{r.text}</div>
            {/if}
            {#if i === rows.length - 1}<div class="tail"></div>{/if}
          {/each}
        </div>
        {#if f.selection.size > 1}
          <div class="selbar">
            <span>{f.selection.size} selected</span>
            <button class="btn sm" onclick={() => f.clearSelection()}>Clear</button>
          </div>
        {/if}
      {/if}
      {#if dropInfo}
        <div class="drop-bar" role="status" aria-live="polite" title={dropInfo.full}>
          <span class="drop-bar-ico"><Icon name="upload" size={13} /></span>
          <span class="drop-bar-text">
            <span class="drop-bar-action">
              {dropInfo.items ? `${dropInfo.action} ${dropInfo.items} to` : `Drop to ${dropInfo.action.toLowerCase()} to`}
            </span>
            <span class="drop-bar-dest">
              <Icon name="folderOpen" size={12} />
              <span class="dest-path">
                {#if dropInfo.parts.prefix}<span class="path-prefix">{dropInfo.parts.prefix}</span>{/if}<span class="path-leaf">{dropInfo.parts.leaf}</span>
              </span>
            </span>
          </span>
        </div>
      {/if}
    </div>
  {/if}
  <Transfers />
</aside>

<style>
  .files {
    display: flex;
    flex-direction: column;
    min-width: 0;
    min-height: 0;
    overflow: hidden;
  }
  .head {
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 8px 6px 6px 8px;
  }
  .views {
    flex: 1;
    min-width: 0;
    display: flex;
    gap: 2px;
    padding: 2px;
    border-radius: 10px;
    background: var(--hover);
  }
  .view {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 5px;
    height: 26px;
    border-radius: 8px;
    color: var(--text-2);
    font-size: 12px;
    font-weight: 550;
  }
  .view span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .view.active {
    background: var(--glass-strong);
    color: var(--text);
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.08);
  }
  .actions {
    display: flex;
    gap: 1px;
  }
  .icon-btn.directory-mismatch {
    background: color-mix(in srgb, var(--orange) 32%, transparent);
    color: var(--text);
  }
  .icon-btn.directory-mismatch:hover:not(:disabled) {
    background: color-mix(in srgb, var(--orange) 48%, transparent);
  }
  .state {
    padding: 24px 16px;
    color: var(--text-3);
    font-size: 12.5px;
    text-align: center;
  }
  .state.error p {
    margin: 0 0 12px;
    color: var(--red);
    word-break: break-word;
    user-select: text;
    -webkit-user-select: text;
  }
  .crumbs {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
    padding: 0 6px;
    min-width: 0;
  }
  .trail {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    overflow-x: auto;
    scrollbar-width: none;
    white-space: nowrap;
    cursor: text;
  }
  .path-input {
    flex: 1;
    min-width: 0;
    height: 24px;
    padding: 0 7px;
    border-radius: 7px;
    border: 1px solid var(--accent);
    background: var(--surface);
    box-shadow: 0 0 0 2px var(--accent-soft);
    color: var(--text);
    font-family: var(--mono);
    font-size: 11.5px;
  }
  .trail::-webkit-scrollbar {
    display: none;
  }
  .crumb {
    flex: none;
    max-width: 140px;
    padding: 1px 4px;
    border-radius: 6px;
    color: var(--text-2);
    font-size: 12px;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .crumb:last-child {
    color: var(--text);
    font-weight: 600;
  }
  .crumb:hover {
    background: var(--hover);
  }
  .crumb.drop {
    background: var(--accent-soft);
    color: var(--accent);
    box-shadow: inset 0 0 0 1.5px var(--accent);
  }
  .sep {
    flex: none;
    color: var(--text-3);
    font-size: 11px;
  }
  .find {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 6px 8px 4px;
    padding: 0 4px 0 9px;
    height: 30px;
    border-radius: 10px;
    background: var(--surface);
    border: 1px solid var(--line);
    color: var(--text-3);
  }
  .find:focus-within {
    border-color: var(--accent);
    box-shadow: 0 0 0 3px var(--accent-soft);
  }
  .find input {
    flex: 1;
    min-width: 0;
    border: 0;
    padding: 0;
    background: transparent;
    box-shadow: none;
    font-size: 12.5px;
  }
  .list-wrap {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .list {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 2px 6px 8px;
    display: flex;
    flex-direction: column;
  }
  .list.drop {
    background: color-mix(in srgb, var(--accent) 4%, transparent);
    box-shadow: inset 0 0 0 2px var(--accent);
    border-radius: 12px;
  }
  .tail {
    flex: 1;
    min-height: 24px;
  }
  .row {
    --depth: 0;
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    width: 100%;
    height: 26px;
    padding: 0 6px 0 calc(4px + var(--depth) * 14px);
    border-radius: 7px;
    color: var(--text);
    font-size: 12.5px;
    text-align: left;
    white-space: nowrap;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.selected {
    background: var(--accent-soft);
  }
  .row.drop {
    background: var(--accent-soft);
    box-shadow: inset 0 0 0 1.5px var(--accent);
  }
  .row.drop-child,
  .note.drop-child {
    background: color-mix(in srgb, var(--accent) 5%, transparent);
  }
  .row.uploaded {
    animation: uploaded-flash 2.4s ease-out;
  }
  @keyframes uploaded-flash {
    0% {
      background: color-mix(in srgb, var(--green) 28%, transparent);
      box-shadow: inset 0 0 0 1.5px color-mix(in srgb, var(--green) 70%, transparent);
    }
    35% {
      background: color-mix(in srgb, var(--green) 20%, transparent);
      box-shadow: inset 0 0 0 1px color-mix(in srgb, var(--green) 50%, transparent);
    }
    100% {
      background: transparent;
      box-shadow: inset 0 0 0 1px transparent;
    }
  }
  .drop-pill {
    flex: none;
    display: inline-flex;
    align-items: center;
    gap: 3px;
    height: 18px;
    padding: 0 6px;
    border-radius: 999px;
    background: var(--accent);
    color: var(--accent-text);
    font-size: 10.5px;
    font-weight: 600;
    letter-spacing: 0.01em;
  }
  .drop-bar {
    position: absolute;
    left: 8px;
    right: 8px;
    bottom: 8px;
    z-index: 3;
    pointer-events: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 7px 10px;
    border-radius: 12px;
    background: var(--glass-strong);
    backdrop-filter: var(--blur);
    -webkit-backdrop-filter: var(--blur);
    border: 1px solid color-mix(in srgb, var(--accent) 55%, var(--glass-border));
    box-shadow: var(--shadow), 0 0 0 2px var(--accent-soft);
    color: var(--text);
  }
  .drop-bar-ico {
    flex: none;
    width: 24px;
    height: 24px;
    border-radius: 8px;
    display: grid;
    place-items: center;
    background: var(--accent);
    color: var(--accent-text);
  }
  .drop-bar-text {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .drop-bar-action {
    font-size: 11px;
    color: var(--text-2);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .drop-bar-dest {
    display: flex;
    align-items: center;
    gap: 4px;
    min-width: 0;
    color: var(--accent);
    font-size: 12px;
    font-weight: 600;
  }
  .drop-bar-dest > :global(svg) {
    flex: none;
  }
  .dest-path {
    flex: 1;
    min-width: 0;
    display: flex;
    font-family: var(--mono);
    font-size: 11.5px;
  }
  .path-prefix {
    flex: 0 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    opacity: 0.78;
  }
  .path-leaf {
    flex: none;
    white-space: nowrap;
  }
  .row.hidden-file .name {
    opacity: 0.6;
  }
  .chev {
    flex: none;
    width: 12px;
    display: grid;
    place-items: center;
    color: var(--text-3);
  }
  .ico {
    flex: none;
    display: grid;
    place-items: center;
    color: var(--text-3);
  }
  .ico.dir {
    color: var(--accent);
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .name :global(mark),
  .name mark {
    background: none;
    color: var(--accent);
    font-weight: 650;
  }
  .hit .dir {
    flex: 0 1 auto;
    max-width: 50%;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    color: var(--text-3);
    font-size: 11px;
  }
  .link {
    color: var(--text-3);
    font-size: 11px;
  }
  .size {
    flex: none;
    color: var(--text-3);
    font-size: 11px;
  }
  .mark {
    flex: none;
    width: 14px;
    text-align: center;
    font-family: var(--mono);
    font-size: 11px;
    font-weight: 700;
    color: var(--orange);
  }
  .git-changed {
    color: var(--orange);
  }
  .git-new,
  .mark.git-new {
    color: var(--green);
  }
  .git-del,
  .mark.git-del {
    color: var(--red);
  }
  .git-del.name {
    text-decoration: line-through;
  }
  .dirty {
    flex: none;
    width: 6px;
    height: 6px;
    margin: 0 4px;
    border-radius: 50%;
    background: var(--orange);
    opacity: 0.8;
  }
  .note {
    --depth: 0;
    flex: none;
    padding: 4px 8px 4px calc(22px + var(--depth) * 14px);
    color: var(--text-3);
    font-size: 12px;
  }
  .note.error {
    color: var(--red);
    word-break: break-word;
  }
  .mk-input {
    flex: 1;
    min-width: 0;
    height: 22px;
    padding: 0 6px;
    border-radius: 6px;
    font-size: 12.5px;
  }
  .selbar {
    flex: none;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 6px 10px;
    border-top: 1px solid var(--line);
    color: var(--text-2);
    font-size: 12px;
  }
  .btn.sm {
    height: 24px;
    padding: 0 9px;
    font-size: 12px;
    border-radius: 8px;
  }
</style>
