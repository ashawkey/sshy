<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { app, LOCAL } from "../lib/app.svelte";
  import { files as api, type GitCommit, type GitDiff, type Preview } from "../lib/api";
  import { errText } from "../lib/files.svelte";
  import { csvDelimiter, formatSize, formatTime, isMarkdown, isNotebook, languageFor } from "../lib/filetype";
  import { parseCsv } from "../lib/csv";
  import { normalizePath } from "../lib/filelinks";
  import { baseName, joinPath, parentPath, tildePath } from "../lib/paths";
  import { copyText, download, openWithSystem, reveal } from "../lib/fileActions";
  import { clearMatches, diffRanges, findRanges, MAX_FIND_MATCHES, paintMatches, scrollToRange } from "../lib/find";
  import Icon from "./Icon.svelte";
  import CodeView from "./CodeView.svelte";
  import DiffView from "./DiffView.svelte";

  type Hl = typeof import("../lib/highlight");

  const v = $derived(app.files.viewer!);
  const host = $derived(v.host);
  const path = $derived(v.path);
  const name = $derived(baseName(path));
  const hf = $derived(app.files.of(host));
  const local = $derived(host === LOCAL);

  /** Media above these sizes are not loaded into the webview. */
  const MAX_IMAGE = 32 * 1024 * 1024;
  const MAX_IMAGE_BYTES_PER_DOCUMENT = 64 * 1024 * 1024;
  const MAX_IMAGE_PATHS = 128;
  const IMAGE_CONCURRENCY = 3;
  const MAX_MEDIA = 160 * 1024 * 1024;
  const MAX_NOTEBOOK = 32 * 1024 * 1024;

  let hl = $state.raw<Hl | null>(null);
  let hlFailed = $state(false);
  let preview = $state<Preview | null>(null);
  let error = $state<string | null>(null);
  let loading = $state(true);
  let tailMode = $state(false);
  let blobUrl = $state<string | null>(null);
  let mediaError = $state<string | null>(null);
  /** Full text of a notebook too big for the text preview. */
  let fullText = $state<string | null>(null);

  type Tab = "file" | "source" | "changes" | "history";
  let tab = $state<Tab>("file");
  let wrap = $state(localStorage.getItem("sshy.viewer.wrap") === "1");
  let split = $state(localStorage.getItem("sshy.viewer.split") === "1");

  let diff = $state<GitDiff | null>(null);
  let diffError = $state<string | null>(null);
  let diffLoading = $state(false);
  let log = $state<GitCommit[] | null>(null);
  let logError = $state<string | null>(null);
  let logLoading = $state(false);
  let commit = $state<GitCommit | null>(null);
  let commitDiff = $state<GitDiff | null>(null);
  let commitError = $state<string | null>(null);

  let rootEl: HTMLDivElement | undefined = $state();
  let bodyEl: HTMLDivElement | undefined = $state();
  let mdEl: HTMLDivElement | undefined = $state();

  const markdown = $derived(isMarkdown(name));
  const notebook = $derived(isNotebook(name));
  const delim = $derived(csvDelimiter(name));
  const rendered = $derived(markdown || notebook || delim !== null);
  const text = $derived(fullText ?? preview?.text ?? "");
  const lang = $derived(languageFor(name));
  const lines = $derived.by(() => {
    if (hl) return hl.splitHighlightedLines(hl.highlight(text, lang));
    // The lazy chunk failed: CodeView expects HTML even for plain text.
    return text.replace(/\n$/, "").replaceAll("&", "&amp;").replaceAll("<", "&lt;").split("\n");
  });
  const table = $derived(delim && preview?.kind === "text" ? parseCsv(text, delim, 2000) : null);

  const renderedHtml = $derived.by(() => {
    if (!hl || preview?.kind !== "text" || tab !== "file") return "";
    const allow = (src: string) => !/^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i.test(src);
    try {
      if (markdown) return hl.renderMarkdown(text, allow);
      if (notebook) return hl.renderNotebook(text, allow);
    } catch (e) {
      return `<p class="render-error">Cannot render: ${hl.escapeHtml(errText(e))}</p>`;
    }
    return "";
  });

  let disposed = false;
  let loadSeq = 0;
  let diffSeq = 0;
  let logSeq = 0;

  async function load(opts: { keepPreview?: boolean; tail?: boolean } = {}) {
    const p = path;
    const seq = ++loadSeq;
    const wantTail = opts.tail ?? tailMode;
    tailMode = wantTail;
    loading = true;
    error = null;
    if (!opts.keepPreview) {
      preview = null;
      fullText = null;
      mediaError = null;
      revokeBlob();
    }
    diffSeq++;
    logSeq++;
    diff = null;
    diffError = null;
    diffLoading = false;
    log = null;
    logError = null;
    logLoading = false;
    commit = null;
    commitDiff = null;
    loadActiveGitTab();
    try {
      const pr = await api.read(host, p, wantTail);
      if (disposed || seq !== loadSeq || p !== path) return;
      if (opts.keepPreview) {
        fullText = null;
        mediaError = null;
        revokeBlob();
      }
      preview = pr;
      if (pr.kind === "text" && pr.truncated && !pr.tail && isNotebook(pr.name) && pr.size <= MAX_NOTEBOOK) {
        const buf = await api.raw(host, p, MAX_NOTEBOOK);
        if (!disposed && seq === loadSeq && p === path) fullText = new TextDecoder().decode(buf);
      }
      if (pr.kind !== "text" && pr.kind !== "binary") void loadMedia(pr, seq);
      if (pr.tail) {
        void tick().then(() => {
          if (bodyEl && seq === loadSeq && p === path && (tab === "file" || tab === "source")) bodyEl.scrollTop = bodyEl.scrollHeight;
        });
      }
    } catch (e) {
      if (!disposed && seq === loadSeq && p === path) error = errText(e);
    } finally {
      if (!disposed && seq === loadSeq && p === path) loading = false;
    }
  }

  function loadActiveGitTab() {
    if (tab === "changes") void loadDiff();
    if (tab === "history") void loadLog();
  }

  function refresh() {
    void load({ keepPreview: true, tail: tailMode });
  }

  function toggleTail() {
    jump = null;
    void load({ keepPreview: true, tail: !tailMode });
  }

  function revokeBlob() {
    if (blobUrl) URL.revokeObjectURL(blobUrl);
    blobUrl = null;
  }

  async function loadMedia(pr: Preview, seq: number) {
    const max = pr.kind === "image" ? MAX_IMAGE : MAX_MEDIA;
    if (pr.size > max) {
      mediaError = `${formatSize(pr.size)} is too large to preview here`;
      return;
    }
    try {
      const buf = await api.raw(host, pr.path, max);
      if (disposed || seq !== loadSeq || pr.path !== path) return;
      revokeBlob();
      blobUrl = URL.createObjectURL(new Blob([buf], { type: pr.mime ?? "application/octet-stream" }));
    } catch (e) {
      if (!disposed && seq === loadSeq && pr.path === path) mediaError = errText(e);
    }
  }

  async function loadDiff() {
    if (diff || diffLoading) return;
    const p = path;
    const seq = ++diffSeq;
    diffLoading = true;
    diffError = null;
    try {
      const d = await api.gitDiff(host, p, null, null, v.staged);
      if (!disposed && seq === diffSeq && p === path) diff = d;
    } catch (e) {
      if (!disposed && seq === diffSeq && p === path) diffError = errText(e);
    } finally {
      if (!disposed && seq === diffSeq) diffLoading = false;
    }
  }

  async function loadLog() {
    if (log || logLoading) return;
    logLoading = true;
    const p = path;
    const seq = ++logSeq;
    logError = null;
    try {
      const l = await api.gitLog(host, p);
      if (!disposed && seq === logSeq && p === path) log = l;
    } catch (e) {
      if (!disposed && seq === logSeq && p === path) logError = errText(e);
    } finally {
      if (!disposed && seq === logSeq) logLoading = false;
    }
  }

  async function showCommit(c: GitCommit) {
    commit = c;
    commitDiff = null;
    commitError = null;
    if (!c.path) {
      commitError = "The file was outside this folder in that commit";
      return;
    }
    try {
      const d = await api.gitDiff(host, path, c.hash, c.path);
      if (commit === c) commitDiff = d;
    } catch (e) {
      if (commit === c) commitError = errText(e);
    }
  }

  function setTab(t: Tab) {
    tab = t;
    closeFind();
    loadActiveGitTab();
  }

  // Consume each open request once, including another jump within the same file.
  let loadedFor = "";
  $effect(() => {
    const request = v;
    untrack(() => {
      const key = `${host}\0${path}\0${request.staged ?? "head"}`;
      jump = request.line == null ? null : { line: request.line };
      tab = jump ? (rendered ? "source" : "file") : request.tab ?? "file";
      if (key !== loadedFor || jump) bodyEl?.scrollTo(0, 0);
      if (key !== loadedFor || (tailMode && (jump || tab === "file"))) {
        loadedFor = key;
        void load({ tail: false });
      } else loadActiveGitTab();
    });
  });

  function decode(s: string) {
    try { return decodeURIComponent(s); } catch { return s; }
  }

  // Already-issued reads still occupy slots after navigation; only the current
  // document can start more work or retain blob URLs.
  let reading = 0;
  let pumpImages: (() => void) | undefined;
  $effect(() => {
    const el = mdEl;
    if (!el || !renderedHtml) return;
    const dir = parentPath(path);
    const sourceHost = host;
    const urls = new Map<string, string | null>();
    const waiting = new Map<string, HTMLImageElement[]>();
    const queue: string[] = [];
    let remaining = MAX_IMAGE_BYTES_PER_DOCUMENT;
    let cancelled = false;

    function show(img: HTMLImageElement, url: string | null) {
      if (url) img.src = url;
      else img.replaceWith(Object.assign(document.createElement("span"), { className: "md-alt", textContent: img.alt || img.dataset.src }));
    }
    async function read(src: string) {
      reading++;
      let url = null;
      try {
        const buf = await api.raw(sourceHost, src, Math.min(remaining, MAX_IMAGE));
        if (!cancelled && buf.byteLength <= remaining) {
          remaining -= buf.byteLength;
          const type = /\.svg$/i.test(src) ? "image/svg+xml" : "";
          url = URL.createObjectURL(new Blob([buf], { type }));
        }
      } catch { /* unavailable or over budget: show alt text */ }
      if (!cancelled) {
        urls.set(src, url);
        for (const img of waiting.get(src)!) show(img, url);
        waiting.delete(src);
      }
      reading--;
      pumpImages?.();
    }
    pumpImages = () => {
      while (queue.length && reading < IMAGE_CONCURRENCY) {
        const src = queue.shift()!;
        if (remaining) void read(src);
        else {
          for (const img of waiting.get(src)!) show(img, null);
          waiting.delete(src);
        }
      }
    };
    const observer = new IntersectionObserver((entries) => {
      if (cancelled) return;
      for (const entry of entries) {
        if (!entry.isIntersecting) continue;
        const img = entry.target as HTMLImageElement;
        observer.unobserve(img);
        const file = decode(img.dataset.src!.split("#")[0]);
        const src = normalizePath(dir && !file.startsWith("/") ? joinPath(dir, file) : file);
        const url = urls.get(src);
        if (url !== undefined) show(img, url);
        else if (waiting.has(src)) waiting.get(src)!.push(img);
        else if (!remaining || urls.size + waiting.size >= MAX_IMAGE_PATHS) show(img, null);
        else {
          waiting.set(src, [img]);
          queue.push(src);
        }
      }
      pumpImages?.();
    }, { root: bodyEl, rootMargin: "300px" });
    for (const img of el.querySelectorAll("img[data-src]")) observer.observe(img);
    return () => {
      cancelled = true;
      pumpImages = undefined;
      observer.disconnect();
      waiting.clear();
      for (const url of urls.values()) if (url) URL.revokeObjectURL(url);
    };
  });

  function scrollToHeading(fragment: string) {
    const id = CSS.escape(decode(fragment));
    mdEl?.querySelector(`[id="${id}"]`)?.scrollIntoView({ block: "start" });
  }

  let anchor = $state.raw<{ request: typeof v; fragment: string } | null>(null);
  $effect(() => {
    if (!anchor) return;
    if (anchor.request === v) {
      if (!mdEl || loading || !renderedHtml) return;
      scrollToHeading(anchor.fragment);
    }
    anchor = null;
  });

  function onRenderedClick(e: MouseEvent) {
    const a = (e.target as HTMLElement).closest("a");
    if (!a) return;
    e.preventDefault();
    if (a.dataset.external !== undefined) {
      const href = a.getAttribute("href") ?? "";
      if (href.startsWith("#")) scrollToHeading(href.slice(1));
      else void openUrl(href).catch(() => {});
    } else if (a.dataset.rel) {
      const dir = parentPath(path);
      if (!dir) return;
      const [file, fragment] = a.dataset.rel.split("#", 2);
      app.files.openViewer({ host, path: normalizePath(joinPath(dir, decode(file))) });
      if (fragment) anchor = { request: app.files.viewer!, fragment };
    }
  }

  // ---------------------------------------------------------------- find

  let findOpen = $state(false);
  let findQuery = $state("");
  let findInput: HTMLInputElement | undefined = $state();
  let ranges: Range[] = [];
  let current = $state(0);
  let count = $state(0);
  let jump = $state.raw<{ line: number } | null>(null);
  const LINE_RE = /^:(\d+)$/;
  let diffView = $state<ReturnType<typeof DiffView>>();
  const query = $derived(findOpen && !LINE_RE.test(findQuery.trim()) ? findQuery : "");
  // Refresh/commit changes clear the data before Svelte unbinds the old view.
  const activeDiff = $derived(tab === "changes" ? diff : tab === "history" ? commitDiff : null);
  const hits = $derived(query && activeDiff ? diffView?.find(query) ?? null : null);
  const targetRow = $derived(hits?.[current]?.row);

  function openFind() {
    findOpen = true;
    void tick().then(() => {
      findInput?.focus();
      findInput?.select();
    });
  }
  function closeFind() {
    if (!findOpen) return;
    findOpen = false;
    rootEl?.focus();
  }

  // Mount the first result of a new virtual search before measuring its range.
  $effect.pre(() => {
    if (hits) current = 0;
  });

  // The rendered subtree can change independently (refresh, lazy highlights,
  // expanded diff gaps, commit selection). Observe it only during a text find.
  $effect(() => {
    const el = bodyEl;
    const q = query;
    if (!el || !q) return;
    const matches = hits;
    let revealFirst = true;
    const rebuild = () => {
      if (matches) {
        // Mounting chunks changes the available ranges, not the search results.
        ranges = diffRanges(el, matches);
      } else {
        ranges = findRanges(el, q);
        current = 0;
      }
      count = ranges.length;
      paintMatches(ranges, current);
      // A just-loaded diff may still be mounting the target. Once revealed,
      // don't undo manual scrolling or navigation to a line or heading.
      if (revealFirst && (!matches || ranges[0])) {
        revealFirst = false;
        if (ranges[0]) scrollToRange(ranges[0]);
      }
    };
    untrack(rebuild);
    const observer = new MutationObserver(rebuild);
    observer.observe(el, { childList: true, subtree: true, characterData: true });
    return () => {
      observer.disconnect();
      clearMatches();
      ranges = [];
      count = 0;
    };
  });

  async function step(d: number) {
    const m = LINE_RE.exec(findQuery.trim());
    if (m) {
      jump = { line: Number(m[1]) };
      tab = rendered ? "source" : "file";
      bodyEl?.scrollTo(0, 0);
      if (tailMode) void load({ tail: false });
      return;
    }
    if (!count) return;
    current = (current + d + count) % count;
    // Allow the target chunk to mount and its ranges to be rebuilt first.
    if (hits) await tick();
    paintMatches(ranges, current);
    if (ranges[current]) scrollToRange(ranges[current]);
  }
  function onFindKey(e: KeyboardEvent) {
    if (e.key === "Enter") {
      e.preventDefault();
      step(e.shiftKey ? -1 : 1);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      closeFind();
    }
  }
  // Mod+F while the viewer is open.
  let seenFind = app.files.viewerFind;
  $effect(() => {
    if (app.files.viewerFind !== seenFind) {
      seenFind = app.files.viewerFind;
      openFind();
    }
  });

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && !e.defaultPrevented) {
      e.preventDefault();
      app.files.closeViewer();
    }
  }

  function toggleWrap() {
    wrap = !wrap;
    localStorage.setItem("sshy.viewer.wrap", wrap ? "1" : "0");
  }
  function toggleSplit() {
    split = !split;
    localStorage.setItem("sshy.viewer.split", split ? "1" : "0");
  }

  onMount(() => {
    rootEl?.focus();
    void import("../lib/highlight").then(
      (mod) => { if (!disposed) hl = mod; },
      () => { if (!disposed) hlFailed = true; },
    );
    return () => {
      disposed = true;
      revokeBlob();
      clearMatches();
    };
  });

  const findLabel = $derived(
    LINE_RE.test(findQuery.trim()) ? "Enter to go" : findQuery ? (count ? `${current + 1}/${count}${count >= MAX_FIND_MATCHES ? "+" : ""}` : "0") : "",
  );
  const crumbs = $derived(tildePath(parentPath(path) ?? "", hf.home));
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="viewer" bind:this={rootEl} tabindex="-1" role="dialog" aria-label={name} onkeydown={onKey}>
  <div class="top">
    <div class="title">
      <span class="name" title={path}>{name}</span>
      <span class="where" title={path}>{host === LOCAL ? "" : `${host}:`}{crumbs}</span>
    </div>
    <div class="tabs" role="tablist">
      <button class="tab" class:active={tab === "file"} onclick={() => setTab("file")}>{rendered ? "Preview" : "File"}</button>
      {#if rendered && preview?.kind === "text"}
        <button class="tab" class:active={tab === "source"} onclick={() => setTab("source")}>Source</button>
      {/if}
      <button class="tab" class:active={tab === "changes"} onclick={() => setTab("changes")} title={v.staged === undefined ? "Changes against HEAD (runs git)" : v.staged ? "Staged changes" : "Unstaged changes"}>Changes</button>
      <button class="tab" class:active={tab === "history"} onclick={() => setTab("history")} title="Commits touching this file (runs git)">History</button>
    </div>
    <div class="acts">
      {#if (tab === "file" && !rendered) || tab === "source"}
        <button class="icon-btn sm" class:active={wrap} title="Wrap lines" aria-label="Wrap lines" onclick={toggleWrap}><Icon name="wrap" size={14} /></button>
      {/if}
      {#if tab === "changes" || (tab === "history" && commit)}
        <button class="icon-btn sm" class:active={split} title="Side by side" aria-label="Side by side" onclick={toggleSplit}><Icon name="columns" size={14} /></button>
      {/if}
      <button class="icon-btn sm" class:spin={loading || diffLoading} title="Refresh" aria-label="Refresh" onclick={refresh}><Icon name="refresh" size={14} /></button>
      <button class="icon-btn sm" title="Reveal in Files" aria-label="Reveal in Files" onclick={() => void app.revealInFiles(host, path)}><Icon name="files" size={14} /></button>
      <button class="icon-btn sm" title="Find ({app.platform === 'macos' ? '⌘F' : 'Ctrl+Shift+F'}; :N goes to line N)" aria-label="Find" onclick={openFind}><Icon name="search" size={14} /></button>
      <button class="icon-btn sm" title="Copy path" aria-label="Copy path" onclick={() => copyText(path)}><Icon name="copy" size={14} /></button>
      <button class="icon-btn sm" title="Open with default app" aria-label="Open with default app" onclick={() => void openWithSystem(host, path)}><Icon name="external" size={14} /></button>
      {#if local}
        <button class="icon-btn sm" title="Show in file manager" aria-label="Show in file manager" onclick={() => void reveal(path)}><Icon name="folder" size={14} /></button>
      {:else}
        <button class="icon-btn sm" title="Download" aria-label="Download" onclick={() => void download(host, [path], false)}><Icon name="download" size={14} /></button>
      {/if}
      <button class="icon-btn sm" title="Close (Esc)" aria-label="Close" onclick={() => app.files.closeViewer()}><Icon name="close" size={14} /></button>
    </div>
  </div>

  {#if findOpen}
    <div class="findbar">
      <Icon name="search" size={13} />
      <input bind:this={findInput} bind:value={findQuery} onkeydown={onFindKey} placeholder="Find, or :line" spellcheck="false" />
      <span class="cnt">{findLabel}</span>
      <button class="icon-btn sm" aria-label="Previous" onclick={() => step(-1)}><Icon name="arrowUp" size={13} /></button>
      <button class="icon-btn sm" aria-label="Next" onclick={() => step(1)}><Icon name="arrowDown" size={13} /></button>
      <button class="icon-btn sm" aria-label="Close find" onclick={closeFind}><Icon name="close" size={13} /></button>
    </div>
  {/if}

  <div class="body" bind:this={bodyEl}>
    {#if tab === "file" || tab === "source"}
      {#if loading && !preview}
        <div class="msg">Loading…</div>
      {:else if error}
        <div class="msg error">{error}</div>
      {:else if preview}
        {#if preview.kind === "text"}
          {#if preview.truncated && !fullText}
            <div class="banner no-find">
              Showing the {preview.tail ? "last" : "first"} 512 KB of {formatSize(preview.size)}.
              <button class="link" onclick={toggleTail}>{preview.tail ? "View head" : "View tail"}</button>
              ·
              <button class="link" onclick={() => void openWithSystem(host, path)}>Open with default app</button>
            </div>
          {/if}
          {#if !hl && !hlFailed}
            <div class="msg">Loading…</div>
          {:else if hl && tab === "file" && (markdown || notebook)}
            <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
            <div class="rendered" class:nb={notebook} bind:this={mdEl} onclick={onRenderedClick}>{@html renderedHtml}</div>
          {:else if tab === "file" && table}
            <div class="table-wrap">
              <table><tbody>
                {#each table.rows as row, i (i)}
                  <tr class:head={i === 0}>
                    <td class="rn no-find">{i === 0 ? "" : i}</td>
                    {#each row as cell, j (j)}<td>{cell}</td>{/each}
                  </tr>
                {/each}
              </tbody></table>
              {#if table.truncated}<div class="msg no-find">Showing the first 2000 rows — see Source for the rest</div>{/if}
            </div>
          {:else if !text}
            <div class="msg">Empty file</div>
          {:else}
            {#if jump && !loading && (jump.line < 1 || jump.line > lines.length)}
              <div class="banner no-find">Line {jump.line} is not in this preview.</div>
            {/if}
            <CodeView {lines} {wrap} jump={preview.tail ? null : jump} showNumbers={!preview.tail} />
          {/if}
        {:else if preview.kind === "binary"}
          <div class="msg">
            Binary file ({formatSize(preview.size)}) — no preview.
            <div class="btns"><button class="btn" onclick={() => void openWithSystem(host, path)}>Open with default app</button></div>
          </div>
        {:else if mediaError}
          <div class="msg">
            {mediaError}
            <div class="btns"><button class="btn" onclick={() => void openWithSystem(host, path)}>Open with default app</button></div>
          </div>
        {:else if !blobUrl}
          <div class="msg">Loading {formatSize(preview.size)}…</div>
        {:else if preview.kind === "image"}
          <div class="media checker"><img src={blobUrl} alt={name} /></div>
        {:else if preview.kind === "video"}
          <div class="media">
            <!-- svelte-ignore a11y_media_has_caption -->
            <video src={blobUrl} controls preload="metadata" onerror={() => (mediaError = "This format cannot be played here")}></video>
          </div>
        {:else if preview.kind === "audio"}
          <div class="media"><audio src={blobUrl} controls preload="metadata" onerror={() => (mediaError = "This format cannot be played here")}></audio></div>
        {:else if preview.kind === "pdf"}
          <iframe class="pdf" src={blobUrl} title={name}></iframe>
        {/if}
      {/if}
    {:else if tab === "changes"}
      {#if diffLoading}
        <div class="msg">Running git…</div>
      {:else if diffError}
        <div class="msg error">{diffError}</div>
      {:else if diff}
        {#if diff.binary}
          <div class="msg">Binary file changed</div>
        {:else if diff.tooLarge}
          <div class="msg">Too large to compare (over 512 KB)</div>
        {:else if diff.status === "unchanged"}
          <div class="msg">{v.staged === undefined ? "No changes against HEAD" : "No changes"}</div>
        {:else}
          {#if diff.status === "untracked"}<div class="banner no-find">Untracked file — not in HEAD</div>{/if}
          {#if diff.status === "deleted"}<div class="banner no-find">{v.staged ? "Staged deletion" : "Deleted in the working tree"}</div>{/if}
          <DiffView old={diff.old} new={diff.new} {lang} {hl} {split} bind:this={diffView} {targetRow} />
        {/if}
      {/if}
    {:else if tab === "history"}
      {#if logError}
        <div class="msg error">{logError}</div>
      {:else if !log}
        <div class="msg">Running git log…</div>
      {:else if !log.length}
        <div class="msg">No commits touch this file</div>
      {:else}
        <div class="history">
          <div class="commits no-find">
            {#each log as c (c.hash)}
              <button class="commit" class:active={commit?.hash === c.hash} disabled={!c.path} onclick={() => void showCommit(c)} title={`${c.hash}\n${c.author}`}>
                <span class="subj">{c.subject}</span>
                <span class="cmeta"><code>{c.short}</code> {c.author} · {formatTime(c.time)}</span>
              </button>
            {/each}
            {#if log.length >= 100}<div class="msg">Showing the latest 100 commits</div>{/if}
          </div>
          <div class="cdiff">
            {#if !commit}
              <div class="msg">Select a commit to see what it changed</div>
            {:else if commitError}
              <div class="msg error">{commitError}</div>
            {:else if !commitDiff}
              <div class="msg">Loading…</div>
            {:else if commitDiff.binary}
              <div class="msg">Binary file changed</div>
            {:else if commitDiff.tooLarge}
              <div class="msg">Too large to compare (over 512 KB)</div>
            {:else}
              <DiffView old={commitDiff.old} new={commitDiff.new} {lang} {hl} {split} bind:this={diffView} {targetRow} />
            {/if}
          </div>
        </div>
      {/if}
    {/if}
  </div>
  {#if preview && (tab === "file" || tab === "source")}
    <div class="foot no-find">
      <span>{formatSize(preview.size)}</span>
      {#if preview.mtime}<span title={new Date(preview.mtime * 1000).toLocaleString()}>modified {formatTime(preview.mtime)}</span>{/if}
      {#if preview.kind === "text" && lang}<span>{lang}</span>{/if}
      {#if preview.kind === "text"}<span>{text.split("\n").length} lines</span>{/if}
    </div>
  {/if}
</div>

<style>
  .viewer {
    position: absolute;
    inset: 0;
    z-index: 8;
    display: flex;
    flex-direction: column;
    background: var(--term-bg);
    outline: none;
    color: var(--text);
  }
  .top {
    flex: none;
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 8px 8px 14px;
    border-bottom: 1px solid var(--line);
  }
  .title {
    flex: 1 1 auto;
    min-width: 0;
    display: flex;
    flex-direction: column;
    line-height: 1.25;
  }
  .name {
    font-weight: 620;
    font-size: 13px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .where {
    color: var(--text-3);
    font-size: 11px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    text-align: left;
  }
  .tabs {
    flex: none;
    display: flex;
    gap: 2px;
    padding: 2px;
    border-radius: 9px;
    background: var(--hover);
  }
  .tab {
    height: 24px;
    padding: 0 10px;
    border-radius: 7px;
    color: var(--text-2);
    font-size: 12px;
    font-weight: 550;
  }
  .tab.active {
    background: var(--glass-strong);
    color: var(--text);
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.08);
  }
  .acts {
    flex: none;
    display: flex;
    gap: 1px;
  }
  .findbar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    padding: 5px 8px 5px 14px;
    border-bottom: 1px solid var(--line);
    color: var(--text-3);
  }
  .findbar input {
    flex: 0 1 280px;
    height: 26px;
    padding: 0 8px;
    border-radius: 8px;
    font-size: 12.5px;
  }
  .cnt {
    min-width: 64px;
    font-size: 11.5px;
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    position: relative;
  }
  .msg {
    padding: 28px 20px;
    color: var(--text-3);
    font-size: 12.5px;
    text-align: center;
  }
  .msg.error {
    color: var(--red);
    word-break: break-word;
    user-select: text;
    -webkit-user-select: text;
  }
  .btns {
    margin-top: 12px;
  }
  .banner {
    position: sticky;
    left: 0;
    padding: 6px 14px;
    background: color-mix(in srgb, var(--orange) 12%, transparent);
    color: var(--text-2);
    font-size: 12px;
  }
  .link {
    color: var(--accent);
    font-size: 12px;
  }
  .media {
    min-height: 100%;
    display: grid;
    place-items: center;
    padding: 16px;
  }
  .media img,
  .media video {
    max-width: 100%;
    max-height: calc(100vh - 180px);
    object-fit: contain;
  }
  .media audio {
    width: min(520px, 90%);
  }
  .checker img {
    background: repeating-conic-gradient(var(--hover) 0 25%, transparent 0 50%) 0 0 / 16px 16px;
  }
  .pdf {
    width: 100%;
    height: 100%;
    border: 0;
    display: block;
    background: #fff;
  }
  .rendered {
    max-width: 880px;
    margin: 0 auto;
    padding: 18px 28px 40px;
    font-size: 14px;
    line-height: 1.65;
    user-select: text;
    -webkit-user-select: text;
    cursor: text;
    overflow-wrap: anywhere;
  }
  .rendered.nb {
    max-width: 1000px;
  }
  .rendered :global(h1),
  .rendered :global(h2) {
    padding-bottom: 0.25em;
    border-bottom: 1px solid var(--line);
  }
  .rendered :global(h1) {
    font-size: 1.8em;
  }
  .rendered :global(h2) {
    font-size: 1.4em;
  }
  .rendered :global(a) {
    cursor: pointer;
  }
  .rendered :global(code) {
    padding: 0.1em 0.35em;
    border-radius: 5px;
    background: var(--code-bg);
    font-size: 0.88em;
  }
  .rendered :global(pre) {
    padding: 12px 14px;
    border-radius: 10px;
    background: var(--code-bg);
    border: 1px solid var(--line);
    overflow: auto;
    font-size: 12.5px;
    line-height: 1.5;
  }
  .rendered :global(pre code) {
    padding: 0;
    background: none;
    font-size: inherit;
  }
  .rendered :global(blockquote) {
    margin: 0;
    padding: 0 1em;
    color: var(--text-2);
    border-left: 3px solid var(--line);
  }
  .rendered :global(table) {
    border-collapse: collapse;
  }
  .rendered :global(th),
  .rendered :global(td) {
    padding: 4px 10px;
    border: 1px solid var(--line);
  }
  .rendered :global(img) {
    max-width: 100%;
  }
  .rendered :global(.md-alt) {
    color: var(--text-3);
    font-style: italic;
  }
  .rendered :global(.nb-cell) {
    display: flex;
    gap: 8px;
    margin: 10px 0 4px;
  }
  .rendered :global(.nb-prompt) {
    flex: none;
    width: 44px;
    padding-top: 12px;
    color: var(--text-3);
    font-family: var(--mono);
    font-size: 11.5px;
    text-align: right;
  }
  .rendered :global(.nb-code) {
    flex: 1;
    min-width: 0;
    margin: 0;
  }
  .rendered :global(.nb-out) {
    margin: 2px 0 8px 52px;
  }
  .rendered :global(.nb-text) {
    margin: 0;
    padding: 4px 0;
    border: 0;
    background: none;
    white-space: pre-wrap;
  }
  .rendered :global(.nb-err) {
    color: var(--red);
  }
  .rendered :global(.nb-md) {
    margin-left: 52px;
  }
  .rendered :global(.nb-img) {
    background: #fff;
  }
  .table-wrap {
    padding: 8px 0 24px;
    min-width: max-content;
  }
  table {
    border-collapse: collapse;
    font-family: var(--mono);
    font-size: 12px;
    user-select: text;
    -webkit-user-select: text;
  }
  td {
    padding: 3px 10px;
    border: 1px solid var(--line);
    white-space: pre;
    max-width: 480px;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  tr.head td {
    position: sticky;
    top: 0;
    background: var(--term-bg);
    font-weight: 650;
  }
  td.rn {
    color: var(--text-3);
    text-align: right;
    border-left: 0;
  }
  .history {
    display: grid;
    grid-template-columns: minmax(220px, 300px) minmax(0, 1fr);
    height: 100%;
  }
  .commits {
    overflow: auto;
    border-right: 1px solid var(--line);
    padding: 6px;
  }
  .commit {
    display: flex;
    flex-direction: column;
    width: 100%;
    padding: 6px 8px;
    border-radius: 8px;
    text-align: left;
    gap: 1px;
  }
  .commit:hover:not(:disabled) {
    background: var(--hover);
  }
  .commit.active {
    background: var(--accent-soft);
  }
  .commit:disabled {
    opacity: 0.45;
  }
  .subj {
    font-size: 12.5px;
    font-weight: 550;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cmeta {
    color: var(--text-3);
    font-size: 11px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .cdiff {
    overflow: auto;
  }
  .foot {
    flex: none;
    display: flex;
    gap: 14px;
    padding: 4px 14px;
    border-top: 1px solid var(--line);
    color: var(--text-3);
    font-size: 11px;
  }
  .spin :global(svg) {
    animation: spin 0.7s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
