<script lang="ts">
  import { app } from "../lib/app.svelte";
  import { api, type TunnelDef, type TunnelKind } from "../lib/api";

  let { def }: { def: TunnelDef } = $props();

  // Local editable copy.
  // svelte-ignore state_referenced_locally
  let d = $state<TunnelDef>({ ...def });
  let preview = $state("");
  let previewError = $state("");
  let saveError = $state("");
  let saving = $state(false);
  let form: HTMLFormElement;

  // svelte-ignore state_referenced_locally
  const isNew = !def.id;
  const KINDS: { kind: TunnelKind; label: string; help: string }[] = [
    {
      kind: "local",
      label: "Local forward",
      help: "Opens a port on this computer that leads to a host:port as seen from the server (ssh -L). Use it to reach a service on the server, e.g. localhost:8888 → Jupyter on the server.",
    },
    {
      kind: "dynamic",
      label: "SOCKS proxy",
      help: "Opens a SOCKS5 proxy on this computer; traffic sent through it leaves from the server (ssh -D).",
    },
    {
      kind: "remote",
      label: "Remote forward",
      help: "The reverse: opens a port on the server that leads back to a host:port as seen from this computer (ssh -R), e.g. let the server reach a service running on your laptop.",
    },
    {
      kind: "custom",
      label: "Custom command",
      help: "Any command, on this computer or on a server through ssh, kept running and restarted when it exits — e.g. a local dev server, autossh, or an ssh one-liner. Leave the host empty for a purely local command.",
    },
  ];

  /** Tunnels this one may start after (not itself). */
  const others = $derived(app.tunnels.filter((t) => t.id !== d.id));

  /** Fill defaults the user left empty (target port = listen port). */
  function normalized(): TunnelDef {
    const out = $state.snapshot(d) as TunnelDef;
    const num = (v: unknown) => (v === "" || v == null || Number.isNaN(Number(v)) ? null : Number(v));
    out.host = out.host.trim();
    out.listenPort = num(out.listenPort);
    out.after = out.after || null;
    if (out.kind === "custom") out.bind = null;
    else out.command = null;
    if (out.kind === "local" || out.kind === "remote") {
      out.targetPort = num(out.targetPort) ?? out.listenPort;
    } else {
      out.targetHost = null;
      out.targetPort = null;
    }
    return out;
  }

  // Live command preview from the backend (same builder that runs it).
  $effect(() => {
    const snapshot = normalized();
    let cancelled = false;
    const t = setTimeout(async () => {
      try {
        const result = await api.tunnelPreview(snapshot);
        if (cancelled) return;
        preview = result;
        previewError = "";
      } catch (e) {
        if (cancelled) return;
        preview = "";
        previewError = String(e);
      }
    }, 150);
    return () => {
      cancelled = true;
      clearTimeout(t);
    };
  });

  async function save() {
    if (saving) return;
    const editing = app.editing;
    saving = true;
    saveError = "";
    try {
      await app.saveTunnel(normalized());
      if (app.editing === editing) app.editing = null;
    } catch (e) {
      saveError = String(e);
    } finally {
      saving = false;
    }
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape") app.editing = null;
    if (e.key === "Enter" && (e.metaKey || e.ctrlKey) && !e.isComposing) {
      e.preventDefault();
      if (!saving && !e.repeat) form.requestSubmit();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="scrim" role="presentation" onclick={(e) => e.target === e.currentTarget && (app.editing = null)}>
  <form
    bind:this={form}
    class="dialog"
    onsubmit={(e) => {
      e.preventDefault();
      void save();
    }}
  >
    <h2>{isNew ? "New persistent command" : "Edit persistent command"}</h2>

    <div class="seg">
      {#each KINDS as k}
        <button type="button" class:on={d.kind === k.kind} onclick={() => (d.kind = k.kind)}>{k.label}</button>
      {/each}
    </div>

    <p class="help">{KINDS.find((k) => k.kind === d.kind)?.help}</p>

    <div class="grid">
      <label>
        <span>Name</span>
        <input bind:value={d.name} placeholder="optional, e.g. jupyter" spellcheck="false" />
      </label>
      <label>
        <span>{d.kind === "custom" ? "SSH host (optional)" : "SSH host"}</span>
        <input
          bind:value={d.host}
          list="sshy-hosts"
          placeholder={d.kind === "custom" ? "empty = this computer" : "Host alias from ~/.ssh/config"}
          spellcheck="false"
        />
        <datalist id="sshy-hosts">
          {#each app.allHosts as h}<option value={h.name}></option>{/each}
        </datalist>
      </label>

      {#if d.kind === "local"}
        <label>
          <span>Local port</span>
          <input type="number" min="1" max="65535" bind:value={d.listenPort} placeholder="8888" />
        </label>
        <label>
          <span>Remote port</span>
          <input type="number" min="1" max="65535" bind:value={d.targetPort} placeholder={String(d.listenPort ?? "same as local")} />
        </label>
        <label>
          <span>Remote target host</span>
          <input bind:value={d.targetHost} placeholder="localhost (as seen from the server)" spellcheck="false" />
        </label>
        <label>
          <span>Bind address</span>
          <input bind:value={d.bind} placeholder="localhost (use 0.0.0.0 to share on LAN)" spellcheck="false" />
        </label>
      {:else if d.kind === "dynamic"}
        <label>
          <span>Local SOCKS port</span>
          <input type="number" min="1" max="65535" bind:value={d.listenPort} placeholder="1080" />
        </label>
        <label>
          <span>Bind address</span>
          <input bind:value={d.bind} placeholder="localhost" spellcheck="false" />
        </label>
      {:else if d.kind === "remote"}
        <label>
          <span>Port on server</span>
          <input type="number" min="1" max="65535" bind:value={d.listenPort} placeholder="9000" />
        </label>
        <label>
          <span>Local port</span>
          <input type="number" min="1" max="65535" bind:value={d.targetPort} placeholder={String(d.listenPort ?? "same")} />
        </label>
        <label>
          <span>Local target host</span>
          <input bind:value={d.targetHost} placeholder="localhost" spellcheck="false" />
        </label>
        <label>
          <span>Bind address on server</span>
          <input bind:value={d.bind} placeholder="(server default)" spellcheck="false" />
        </label>
      {:else}
        <label class="wide">
          <span>Command</span>
          <textarea
            class="mono"
            rows="3"
            bind:value={d.command}
            spellcheck="false"
            placeholder={d.host.trim() ? "ssh -N -L 8888:localhost:8888 {host}" : "npm run dev --prefix ~/projects/site"}
          ></textarea>
          <small>
            Runs directly on this computer (no shell — wrap it in <code>sh -c '…'</code> for pipes or
            <code>cd</code>). <code>{"{host}"}</code> is replaced with the host above. For <code>ssh</code>,
            <code>-f</code> is dropped (sshy supervises the process), <code>-N</code> is added when there is no remote
            command, and keep-alive options are added unless you set them.
          </small>
        </label>
        <label>
          <span>Readiness port (optional)</span>
          <input type="number" min="1" max="65535" bind:value={d.listenPort} placeholder="local port to probe" />
        </label>
      {/if}
    </div>

    <label class="after">
      <span>Start after</span>
      <select bind:value={d.after}>
        <option value={null}>— no dependency (start right away)</option>
        {#each others as t (t.id)}
          <option value={t.id}>{t.name} · {t.host || "this computer"}</option>
        {/each}
      </select>
      <small>
        Waits until that one is running, and restarts after it reconnects — e.g. when this tunnel goes through a
        SOCKS proxy defined above.
      </small>
    </label>

    <div class="preview">
      <span>Runs</span>
      {#if previewError}
        <code class="bad">{previewError}</code>
      {:else}
        <code>{preview}</code>
      {/if}
    </div>

    {#if saveError}<p class="error">{saveError}</p>{/if}

    <footer>
      <label class="check">
        <input type="checkbox" bind:checked={d.enabled} />
        Keep running (starts now and with the app)
      </label>
      <div class="buttons">
        <button type="button" class="btn" onclick={() => (app.editing = null)}>Cancel</button>
        <button type="submit" class="btn primary" disabled={saving}>{isNew ? "Create" : "Save"}</button>
      </div>
    </footer>
  </form>
</div>

<style>
  .scrim {
    position: fixed;
    inset: 0;
    z-index: 50;
    display: flex;
    justify-content: center;
    align-items: flex-start;
    padding: max(24px, 9vh) 16px 16px;
    background: rgba(10, 14, 24, 0.28);
    -webkit-backdrop-filter: blur(4px);
    backdrop-filter: blur(4px);
    animation: fade 0.15s;
  }
  .dialog {
    width: min(620px, 100%);
    max-height: 100%;
    overflow-y: auto;
    padding: 18px 20px 16px;
    border-radius: 24px;
    background: var(--glass-strong);
    box-shadow: var(--shadow-lg), var(--glass-shine);
    animation: pop 0.18s ease-out;
  }
  h2 {
    margin: 0 0 14px;
    font-size: 17px;
    letter-spacing: -0.01em;
  }
  .seg {
    display: flex;
    gap: 2px;
    padding: 2px;
    margin-bottom: 16px;
    border-radius: 11px;
    background: var(--hover);
  }
  .seg button {
    flex: 1;
    height: 28px;
    border-radius: 9px;
    color: var(--text-2);
    font-size: 12.5px;
    font-weight: 550;
    transition:
      background 0.15s,
      color 0.15s;
  }
  .seg button:hover:not(.on) {
    color: var(--text);
  }
  .seg button.on {
    color: var(--accent);
    background: var(--popover);
    box-shadow: var(--shadow);
  }
  .help {
    margin: -6px 2px 14px;
    color: var(--text-2);
    font-size: 12.5px;
    line-height: 1.5;
  }
  .after {
    margin-top: 12px;
  }
  select {
    height: 36px;
  }
  .grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px 14px;
  }
  label {
    display: flex;
    flex-direction: column;
    gap: 5px;
    min-width: 0;
  }
  label > span {
    color: var(--text-2);
    font-size: 12px;
    font-weight: 600;
  }
  input:not([type="checkbox"]) {
    height: 36px;
  }
  .wide {
    grid-column: 1 / -1;
  }
  textarea {
    resize: vertical;
    font-size: 12px;
  }
  small {
    color: var(--text-3);
    line-height: 1.5;
  }
  code {
    font-size: 11.5px;
    color: var(--text-2);
  }
  .preview {
    display: flex;
    gap: 10px;
    align-items: baseline;
    margin-top: 16px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--code-bg);
    border: 1px solid var(--line);
  }
  .preview span {
    flex: none;
    font-size: 10.5px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.05em;
    color: var(--text-3);
  }
  .preview code {
    color: var(--text);
    word-break: break-all;
    user-select: text;
    -webkit-user-select: text;
  }
  .preview code.bad,
  .error {
    color: var(--red);
  }
  .error {
    margin: 10px 0 0;
  }
  footer {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    margin-top: 18px;
  }
  .check {
    flex-direction: row;
    align-items: center;
    gap: 8px;
    color: var(--text-2);
  }
  .check input {
    accent-color: var(--accent);
  }
  .buttons {
    display: flex;
    gap: 8px;
  }
  @keyframes fade {
    from {
      opacity: 0;
    }
  }
  @keyframes pop {
    from {
      opacity: 0;
      transform: scale(0.97);
    }
  }
</style>
