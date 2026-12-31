# AGENTS.md — sshy implementation guide

Notes for anyone (human or AI agent) working on the code. User-facing documentation lives in
[README.md](README.md).

sshy is a minimal desktop SSH terminal + tunnel manager: a **Tauri 2** app with a **Rust** backend and a
**Svelte 5** frontend rendering terminals with **xterm.js 6**. All SSH work is delegated to the system
`ssh` binary — sshy never implements the SSH protocol, so the user's ssh config, agent, keys, `ProxyJump`
etc. behave exactly as on the command line.

## Repository layout

```
src-tauri/                  Rust backend (Tauri 2)
  src/lib.rs                commands, store, PATH fix, wake detector, app setup/teardown
  src/pty.rs                pseudo-terminals: local shell or `ssh <host>`, output streaming, foreground watch
  src/tunnels.rs            tunnel definitions, command building, supervision, persistence
  src/sshconfig.rs          ~/.ssh/config reader (host list for the sidebar)
  src/files/                file browser: mod.rs (commands), fs.rs (local / remote Fs, exec, sessions),
                            sftp.rs (minimal SFTP v3 client), parse.rs (git / rg / grep output)
  capabilities/default.json webview permissions
  tauri.conf.json           window, bundle (version lives here), macOS traffic-light position
src/                        Svelte 5 frontend
  main.ts                   entry: applies theme + platform attribute before first paint
  App.svelte                layout, terminal slots, reconnect countdown timer, global shortcuts
  app.css                   design tokens (light/dark), glass surfaces, shared controls
  components/               Sidebar, TabBar + TabStrip, Panes, TunnelsPanel, TunnelEditor, SearchBar,
                            QuickSwitcher, ContextMenu, Icon
  lib/api.ts                typed wrappers for every Tauri command
  lib/app.svelte.ts         app state (runes): tabs, panes, hosts, tunnels, layout persistence, host reconnects
  lib/layout.ts             split trees of a tab (panes, geometry, drop zones) and session restore
  lib/terminal.ts           TermSession: one xterm + its pty, keys, resize, history, titles
  lib/keys.ts               key translation (macOS line editing, Shift+Enter), OSC 52, WebKit IME guard
  lib/terminalSelection.ts  optional OSC 777 selection profile, copy precedence and fixed shortcuts
  lib/command.ts            ssh tab titles: command / prompt / cwd heuristics
  lib/order.ts              sidebar reordering helpers
  lib/theme.ts              system/light/dark choice and change notifications
  lib/fontsize.ts           terminal font size: zoom steps, clamping, persistence
  lib/alert.ts              app-icon alert (badge / overlay / attention) for things that gave up
  lib/reconnect.ts          per-host ssh reconnect state machine and retry limits
  lib/files.svelte.ts       file browser state: per-host HostFiles, panel, viewer, transfers
  lib/fileActions.ts        open / download / upload / context-menu items for files
  lib/highlight.ts          highlight.js + Markdown / notebook rendering (lazy chunk, loaded by the viewer)
  lib/filetype.ts, fuzzy.ts, diff.ts, csv.ts, paths.ts, find.ts, filelinks.ts   pure helpers of the file browser
tests/                      unit tests for the pure TS modules (node --test)
preview.html                browser harness with a mocked backend (see below)
site/                       GitHub Pages landing page
.github/workflows/          release.yml (three-OS builds + GitHub release), pages.yml
```

## Architecture

### Backend (`src-tauri/src`)

**Commands** (registered in `lib.rs`, wrapped one-to-one in `src/lib/api.ts`):

| Area | Commands |
|---|---|
| ssh config | `list_hosts`, `ssh_config_path`, `platform` |
| terminals | `pty_spawn`, `pty_write`, `pty_write_binary`, `pty_resize`, `pty_kill`, `pty_kill_all` |
| tunnels | `tunnels_get`, `tunnel_upsert`, `tunnel_delete`, `tunnel_set_enabled`, `tunnel_restart`, `tunnel_logs`, `tunnel_preview` |
| key/value store | `store_read`, `store_write`, `store_remove` |
| files | `files_home`, `files_visible`, `files_list`, `files_stat`, `files_stat_many`, `files_exists`, `files_mkdir`, `files_read`, `files_raw`, `files_open_local`, `files_transfer`, `files_cancel`, `files_find`, `files_search` |
| git | `git_status`, `git_diff`, `git_log` |

(`files` / `git` commands are wrapped in `api.ts`'s `files` object.)

**Events** to the webview: `tunnel-status` (one `TunnelStatus` per change) and `system-resumed`.

**`pty.rs` — terminals.** `pty_spawn(id, target, cols, rows, cwd, on_event)` opens a pty (portable-pty) running
either the local login shell (`$SHELL -l`; `pwsh`/`powershell` on Windows) or
`ssh -o ServerAliveInterval=5 -o ServerAliveCountMax=3 -o ConnectTimeout=10 <host>`. `cwd` is the tab's last
working directory: a local shell starts there if it still exists (else in home); for ssh an absolute or `~/…`
path becomes `ssh -t <host> "cd <dir>; exec \"$SHELL\" -l"`, unless `ssh -G` shows a `RemoteCommand` for the
host (ssh would refuse the command). Output streams over a
per-spawn Tauri `Channel<PtyEvent>`:

- `Data { data }` — UTF-8 text; an incomplete multi-byte sequence at a read boundary is carried over to the
  next read (`decode_utf8`).
- `Exit { code }` — sent by the reader thread after EOF. A separate thread waits on the child and drops the
  master once it exits (needed for ConPTY to deliver EOF on Windows).
- `Foreground { busy, name }` — local shells on Unix only: a thread polls the pty's foreground process group
  every 400 ms (`process_group_leader`) and reports changes plus the process name (`/proc/<pid>/comm` on
  Linux, `ps` elsewhere). The name is re-read a few times after a change because right after `fork` the child
  still carries sshy's own name.
- `Cwd { path }` — the same thread reports changes of the shell's working directory (`/proc/<pid>/cwd` on
  Linux, `proc_pidinfo(PROC_PIDVNODEPATHINFO)` on macOS).

Each spawn gets a fresh id (`<tab>-<generation>`), so events from a killed pty can never reach a newer one.
Input (`pty_write`) is queued to a per-session writer thread: a pty write blocks while the program doesn't
read (a big paste into a frozen ssh session), and must not hold the sessions lock or the IPC thread.

**`tunnels.rs` — tunnels / persistent commands** (the UI calls them "persistent commands"). A `TunnelDef`
(`local` / `remote` / `dynamic` / `custom`, ports, bind address, `command`, `enabled`) is persisted in
`tunnels.json` (one that doesn't parse is moved to `tunnels.json.bad` instead of being overwritten). A
`custom` def may have an empty `host`: it is a local command (shown under "This computer";
`{host}` is then rejected). `build_command` turns it into `(program, args)`; for
ssh commands `normalize_ssh` parses ssh's flag clusters (options that take a value are listed in
`SSH_ARG_OPTS`; like OpenSSH it also reads options after the destination, up to the first other argument,
which starts the remote command), drops `-f`, adds `-N` when there is no remote command, and injects
`ExitOnForwardFailure=yes`, `ServerAliveInterval=10`, `ServerAliveCountMax=3`, `ConnectTimeout=10` and
`BatchMode=yes` unless the user set them. `tunnel_preview` shows exactly this command.

Each enabled tunnel has a supervisor thread:

- spawns the process (stdin null; stdout and stderr go into a 200-line log, decoded lossily so invalid UTF-8
  never closes the pipe; stderr's last line is the exit
  reason; `CREATE_NO_WINDOW` on Windows). On Unix it leads its own process group and `kill_child` sends the
  group SIGTERM first, so e.g. `npm run dev` doesn't leave its node child behind;
- marks it `connecting`, then `running` once its local port accepts a TCP connection (or after 3 s when there
  is no port to probe);
- on exit records the run's last stderr line as the reason, waits with backoff (1, 5, 10 s; reset after 30 s
  of uptime) and respawns. When the third retry fails too it gives up: state `error` with
  "gave up after 3 retries: <reason>", until the user restarts it (Restart button, toggling it) or the system
  wakes up (`on_resume` also restarts gave-up network tunnels).

**Ordered start (`after`).** A tunnel may name another tunnel it depends on. Before every spawn the supervisor
checks it: while the dependency is not `running` the tunnel sits in `waiting` (polling every 300 ms) instead
of spawning. Whenever a tunnel's process exits, or it is stopped, `kick_dependents` restarts the tunnels that
depend on it, so they wait for it again rather than hanging on a dead path; after a wake-up every tunnel is
kicked and dependents naturally start after their dependency is back. `check_dependency` rejects
self-references and cycles on save; deleting a tunnel clears references to it; a dangling reference is
ignored.

A `generation` counter per tunnel makes `start`/`stop` race-free: a superseded supervisor notices the
mismatch and exits. `on_resume` sets a `kick` flag that kills and restarts active tunnels immediately — only those that use the
network (`uses_network`: a host is set or the program is ssh); local commands keep running.

Orphan protection: on Linux children get `PR_SET_PDEATHSIG(SIGTERM)`; on all Unixes the pid and command line
of every child go to `tunnel-pids.json`, and on startup any process whose pid *and* command line still match
is killed (guards against pid reuse). A clean quit (`RunEvent::Exit`) kills all children and removes the file.
On Windows children are assigned to a Job object with `KILL_ON_JOB_CLOSE`, so they die with sshy.
This startup cleanup assumes one sshy at a time: `tauri-plugin-single-instance` (registered first in
`lib.rs`) turns a second launch into "show the running window", which would otherwise kill the live tunnels.

**`sshconfig.rs`.** Reads `~/.ssh/config` and `Include`d files (globs, `~`, paths relative to `~/.ssh`,
depth-limited) and lists concrete `Host` aliases in file order, with `HostName`/`User`/`Port`/`ProxyJump`
(first value wins, as in ssh). Wildcard patterns and `Match` blocks are skipped. It only feeds the sidebar;
connecting is always `ssh <alias>`.

**`files/` — file browser.** Every command takes a `host`: `@local` is this computer (`std::fs`, programs
run locally), anything else an ssh alias (`Fs::Remote`). Both sides share limits and parsers.

- *Lazy sessions.* A `Remote` connects on its first request: `ssh … -s <host> sftp`, spoken by `sftp.rs` (an
  SFTP v3 client multiplexing requests by id over the child's stdin/stdout, 32 KiB chunks, 32 in flight;
  `posix-rename@openssh.com` for replacing renames). Commands (git, rg, grep, find) run as
  `ssh … <host> "cd '<dir>' && exec <argv…>"` with every word `sh_quote`d; exit 127 means "not installed",
  255 an ssh failure. The shared options are `BatchMode=yes`, `ConnectTimeout=10`, keep-alives,
  `ClearAllForwardings=yes` (never fight the user's tunnels), `RemoteCommand=none`, `RequestTTY=no`, plus
  `ControlMaster=auto`, `ControlPath=/tmp/sshy-<uid>/%C`, `ControlPersist=60` unless `ssh -G` shows the user's
  own `ControlPath` (none on Windows). The reaper thread (every 15 s) closes sessions unused for 2 minutes,
  except the host the panel shows (`files_visible`); `on_resume` drops all sessions (the next request
  reconnects); `shutdown` (`RunEvent::Exit`) closes them and sends `ssh -O exit` to our masters. A request
  that fails because the session died is retried once on a fresh one.
- *Limits.* Listings stop at 2000 entries; `files_read` returns `text` (first 512 KiB, or last 512 KiB when
  `tail` is set, `truncated`) unless
  the extension says image / video / audio / pdf or the first 8 KiB have a NUL or invalid UTF-8 (`binary`);
  `files_raw` returns bytes (`ipc::Response`) up to the caller's `max` (≤ 256 MiB); the viewer turns them into
  blob URLs (images ≤ 32 MiB, other media ≤ 160 MiB). `files_open_local` copies remote files (≤ 1 GiB) to
  `<cache>/open/<host>/…` and opens them with the system app.
- *Transfers.* `files_transfer(from, to, sources, destDir, destName)` copies files or folders (recursively,
  not following linked folders, ≤ 20 000 files) between `@local` and a host, writing `.<name>.sshy-part`
  then renaming over the target; progress via a `Channel<TransferEvent>`, cancelled by `files_cancel`.
- *Search.* `files_find` lists paths for fuzzy finding (`git ls-files --cached --others --exclude-standard`,
  else a walk / `find` that prunes `.git`, `node_modules`, …; ≤ 200 000). `files_search` runs
  `rg --json --no-config --hidden --glob !.git --max-count 50 --max-filesize 1M …`, falling back to
  `grep -rIn --null` (ranges then come from the `regex` crate); 1000 matches / 300 files / 50 per file, 8 s;
  a newer search on the host cancels the previous one (per-host generation counter).
- *Git* only runs on request: `git_status` (`rev-parse --show-toplevel`, `status --porcelain=v1 -z --branch
  --untracked-files=all`, `diff --numstat -z HEAD`; ≤ 500 changes), `git_diff` (`cat-file blob HEAD:./<name>`
  vs the file, or `<c>^:<path>` vs `<c>:<path>` for a commit; both texts are returned and diffed in the
  webview), `git_log` (`log --follow -n100 --name-only` with `%x1e`/`%x1f` separators).

**`lib.rs` — the rest.**

- `fix_path_env` (Unix): GUI apps on macOS get a minimal `PATH`, so at startup `PATH` is taken from
  `$SHELL -l -c`, delimited by markers to ignore profile output, with a 3 s timeout.
- Wake detector: a thread sleeps 5 s at a time; a gap of more than 15 s means the machine was suspended, so
  it calls `TunnelManager::on_resume` and emits `system-resumed`.
- Store: `store_*` read and write files under `<app_data_dir>/store/`. Keys are validated (no `..`, no
  absolute paths) and writes are atomic (temporary file + rename).

### Frontend (`src`)

**State** — `lib/app.svelte.ts` exports a single `AppState` (`app`) built on Svelte 5 runes. `TermSession`
objects (xterm instances) live in a plain `Map`, outside reactivity; reactive `TermInfo` records (`app.terms`)
mirror what the UI needs (`state`, `title`, `proc`, `cwd`, `hoveredLink`). The local host is the key `@local`, and
the pinned tunnels tab is `@tunnels`.

**Tabs and split panes** — there is one top bar per host: the pinned persistent-commands tab, then the host's
tabs (`app.tabs`, in bar order; `activeByHost` holds the active one). A tab is a split tree (`lib/layout.ts`)
whose leaves are terminals, plus the `focus`ed pane, which has the keyboard and names the tab. Splitting
(`splitTab`, ⌘D / ⇧⌘D, Ctrl+Shift+D / E) puts a new shell beside the focused pane, in its directory. `Mod+W`
closes the focused pane and the tab with its last one; the tab's × closes all its panes. Dragging a tab
along the bar reorders it; dropping it on an edge of a pane of the active tab moves its panes into that tab
(`mergeTab`). Panes have no strip of their own.

**Terminal slots** — `Panes.svelte` renders one absolutely positioned slot per terminal (all hosts) and
places the active tab's panes using `paneRects`; the rest are `display: none`. Dividers are drawn from
`dividers`. The xterm element is created once and appended to its slot (`TermSession.attach`), so switching
tabs or re-splitting never re-creates a terminal. Only visible terminals hold a WebGL context.

**`TermSession`** (`lib/terminal.ts`), aligned with ene/web's terminal:

- addons: fit, serialize, Unicode 11 (`allowProposedApi`), web links (`WebLinksAddon`), WebGL
  (falls back to the DOM renderer on failure or context loss);
- web links (`http:`/`https:` via `safeWebUrl`) work for both plain URLs (`WebLinksAddon`) and OSC 8
  hyperlinks (`Terminal` `linkHandler`, used by Markdown renderers / Claude Code / git; without `linkHandler`,
  xterm falls back to `confirm()` + `window.open()`, which WKWebView blocks). Left-click without a selection
  opens via the opener plugin; hovering previews the URL in `TabBar.svelte`; right-clicking opens the glass
  `ContextMenu` with Open Link / Copy Link;
- file links (`lib/filelinks.ts`) work for both OSC 8 `file://` hyperlinks and plain-text file paths (absolute,
  `~/…`, or relative to `TermSession.workdir`, with optional `:line[:col]` / `(line,col)` / `#Lline` / `, line N`
  suffixes). A custom `ILinkProvider` (registered after `WebLinksAddon`) validates candidates against the
  terminal's host via batched `files_stat_many` with a per-host TTL + error-backoff cache (`FileStatCache`),
  ignoring directories and non-existent paths. Shift+click opens `FileViewer` at the given line, if any;
  hovering shows the path in the tab bar (`.term-link-tip`); right-clicking offers Preview File,
  Reveal in Files, and Copy Path. Non-HTTP schemes other than validated `file://` (e.g. `javascript:`) stay
  disabled and `file://` is never passed to the system opener;
- opaque light/dark palettes; `watchTheme` swaps them live;
- font size is global (`app.fontSize`, `localStorage` `sshy.fontSize`): `Ctrl` (`⌘` on macOS) + `=`/`-`/`0`
  are app shortcuts (`matchShortcut`), and `setFontSize` refits each terminal;
- resizes are debounced 120 ms, skipped while hidden, deduplicated before calling `pty_resize`, and redone
  after fonts load. While a local program owns the terminal (`Foreground.busy`), narrowing clips instead of
  reflowing, using xterm's `windowsMode` — removed from xterm 6's typings but still registered and honoured,
  hence the cast;
- restored scrollback is written with `replaying = true`; input is dropped until xterm has parsed it, so
  xterm's answers to queries in old output don't reach the shell;
- copy/paste on Windows/Linux is Ctrl+Shift+C/V (macOS keeps ⌘C/V). Right-click on all platforms opens the
  liquid-glass `ContextMenu` (`Copy`, `Paste`, `Find`, `Split Right`, `Split Down`, `Clear`, plus `Open Link`
  / `Copy Link` on hovered links) instead of macOS's browser/editing webview menu or raw OS popups;
- exception: live alternate-screen apps may announce `OSC 777;selection;begin[;edit-keys] BEL`.
  `app-menu` delegates right-click when mouse reporting is active (Shift overrides). `copy-key` sends
  CSI-u Ctrl+Shift+C (`ESC [ 99;6u`) through the same PTY input path as mouse-up, expecting OSC 52.
  A native selection takes precedence. Without `copy-key`, optional `set;<base64>` snapshots (UTF-8,
  ≤1 MiB), `clear` and `large` only affect the next explicit copy. Each `begin` replaces the profile;
  reset on `end`, buffer switch or PTY teardown. Never activate from scrollback or infer capabilities
  from a program name. `App.svelte` lets the target terminal handle declared shortcuts before app shortcuts;
- OSC 52 writes go to the clipboard plugin (read requests are ignored); `onBinary` goes out through
  `pty_write_binary` as raw bytes;
- `keySequence` (`lib/keys.ts`) handles keys xterm.js drops or encodes unhelpfully. Shift+Enter sends LF.
  On macOS: ⌘←/→ send Ctrl-A/Ctrl-E at a prompt but real Home/End sequences in the alternate screen
  (respecting application-cursor mode); ⌘⌫ sends Ctrl-U; ⌥←/→ send ESC b / ESC f;
- `ImeInputGuard` (`lib/keys.ts`) works around an xterm.js 6 + macOS WebKit (WKWebView / Safari) IME bug
  (upstream `xtermjs/xterm.js#5887`, `#5374`): direct-commit CJK punctuation that needs Shift (`？`, `！`,
  `（`, `）`, `：`, …) fires `input` (`insertText`, `composed=true`) *before* `keydown(229)` with no
  `composition*`/`keypress`, so `keydown(Shift)` sets `_keyDownSeen = true`, causing xterm's `_inputEvent`
  to drop it while `CompositionHelper._handleAnyTextareaChanges` sees an empty textarea diff. The guard
  delivers `ev.data` on the next macrotask only when xterm emitted nothing via `keypress`/`_inputEvent`/timers.

**Tab titles** — local tabs use the backend's foreground process name (VS Code behaviour). ssh tabs can't see
the remote process, so `lib/command.ts` parses the line submitted with Enter (prompt up to `$ # % ❯ › »`, then
the program name, skipping `sudo`/`env`/`VAR=…` wrappers), shows it if it is still running after 400 ms, and
clears it when a prompt reappears (`isPromptLine` requires `<char> ` before the cursor). Idle ssh tabs show
the prompt's directory (`promptCwd`); the fallback is the OSC title, then the host.

**Reconnects** are per host, not per tab (`lib/reconnect.ts`, wired via `hostLost` / `runAttempt` /
`reconnectHost` in `app.svelte.ts`):

- ssh exiting with 255 means a connection failure. The tab goes to `reconnecting` and reports the last output
  line (ssh's error) and whether it had been healthy.
- The first failure of a round schedules the next attempt (1, 5, 10 s); failures from the host's
  other tabs during that round join it without being counted. An attempt reconnects all waiting tabs of the
  host.
- After `MAX_HOST_FAILURES` (3) the host is `failed` and waits for the user. A connection that stays up for
  12 s (`HEALTHY_AFTER`, longer than `ConnectTimeout`) clears the host's state.
- `system-resumed` and the browser `online` event immediately fire pending backoff timers for hosts still
  `retrying` (without resetting `failures`), and never revive `failed` hosts so background wake/network events
  cannot loop forever.
- Any other exit code is the remote shell's own exit, with no automatic retry. `TermSession` prints the
  Enter prompt inline: Enter reconnects one exited session or all waiting sessions of a failed host.

**Sidebar** — groups are derived, not stored: *Connected* = hosts with open tabs. The user's order is one
global list (`hostOrder`, saved in the layout); `moveWithinGroup` lets members of a group swap the slots they
hold, so other groups keep their positions. Dragging uses pointer events (4 px threshold, pointer capture,
gap computed from row midpoints, Escape cancels, the click that ends a drag is swallowed), not HTML5 drag and
drop, which desktop webviews handle inconsistently. `Alt+↑/↓` reorders from the keyboard.

**App-icon alert** — `app.problems` (`problemCount` in `lib/alert.ts`) counts enabled persistent commands in
`error` plus hosts whose reconnects are `failed`. `IconAlert` mirrors it on the app icon: macOS sets the Dock
badge (`setBadgeCount` → badge label), Windows has no badge count so it sets a red-dot taskbar overlay
(`setOverlayIcon`), Linux sets the launcher count where libunity is available (Ubuntu dock, some KDE/GNOME
docks). When the count grows while the window is unfocused it also calls `requestUserAttention`: one Dock
bounce on macOS, the orange taskbar flash until focused on Windows, the urgency hint on Linux. Focusing the
window cancels the request. The permissions for these are in `capabilities/default.json`.

**File browser** — `app.files` (`FilesState`, `lib/files.svelte.ts`) holds one `HostFiles` per host, created
on first use and shared by the host's tabs: root folder, open folders (lazy listings, re-listed by Refresh
only), selection, fuzzy-find index (30 s TTL, built on the first query), search and git state. The panel is
the third grid column of `App.svelte` (resizable, width in `session.json` with each host's root and open
folders); it always starts closed, and opening it (`toggleFiles`) is what calls `start` and connects.
The Refresh button re-lists the current folder and its expanded subfolders. When the focused terminal's
working directory differs, the same button highlights without making requests; clicking it first jumps
via `syncFilesToTerminal` (resolve `~`, stat the target), then refreshes there.
`cdInTerminal` types `cd -- '<dir>'` (PowerShell: `Set-Location -LiteralPath`) only when
`TermSession.atPrompt`. The breadcrumb bar doubles as a Go-to-Path input (clicking its empty area, double-clicking,
or its edit button) that jumps to a directory or opens a file directly. `FileViewer` overlays the terminal area
(Esc or `Mod+W` closes it without closing the terminal tab behind it; `Mod+F` finds in it via the CSS Custom
Highlight API, `:N` jumps to a line; top bar includes Refresh and Reveal in Files; truncated text files can toggle
between head and tail); it lazy-loads `lib/highlight.ts`. Markdown is rendered with
`marked` with raw HTML escaped, links limited to http(s)/mailto/anchors (relative links open in the viewer)
and local images loaded as blobs. Code is highlighted as a whole file (≤ 200 000 chars), split per line and
rendered in 200-line chunks with `content-visibility: auto`. Diffs use the `diff` package (1 s timeout) with
unchanged runs folded to 3 lines of context. Syntax colours are `--syn-*` tokens in `app.css`. Uploads come
from the native file dialog (`tauri-plugin-dialog`) or OS drag and drop (`onDragDropEvent`, rows carry
`data-drop-dir`). Context menus reuse `ContextMenu.svelte` with an `items` list (`ItemsContextMenu`).

**Persistence** — `store/session.json` holds the layout (selected host, `hostOrder`, `terms` with their last
`workdir` — the local shell's `Cwd` or the ssh prompt's `promptCwd` —, `tabs` with their split trees, active
tab per host), written 300 ms after changes. `restoreSession` also reads older files: before split panes
`tabs` were the terminals (each becomes its own tab), and v0.1.7's tab groups only contribute the active
terminal. `store/history/<terminal>.txt` holds serialized scrollback
(3000 rows, no alternate buffer, no modes), written every 15 s for changed tabs and for all tabs in
`onCloseRequested`. On startup the frontend first calls `pty_kill_all` (a webview reload would otherwise
leave the previous page's shells running), then restores tabs and reconnects them. The theme choice is in
`localStorage` (`sshy.theme`).

**Theme and platform** — `app.css` defines tokens on `:root` (light), overridden for dark under
`prefers-color-scheme` unless `data-theme="light"`, and under `data-theme="dark"`. `applyTheme` also calls
`setTheme` so the native title bar matches. `data-platform` is set synchronously in `main.ts` (user agent)
so macOS layout rules apply on the first frame.

**macOS window** — `titleBarStyle: Overlay` with `trafficLightPosition {x: 24, y: 32}`; in tao, `y` ends up as
the buttons' vertical centre. The sidebar has no brand header: on macOS an empty, draggable `.head` strip (40 px,
only shown under `[data-platform="macos"]`) keeps the buttons clear of the host filter; on Windows and Linux
the native title bar already shows the icon and name, so the sidebar starts with the filter. Double-clicking the tab bar's empty area
(a `data-tauri-drag-region`) zooms/maximizes the window like a native title bar. Windows and Linux keep native
decorations.

## Development

Prerequisites: Node 22+ (the TS tests use `--experimental-strip-types`), stable Rust, and on Linux:

```sh
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev
```

```sh
npm install
npm run tauri dev      # app with hot reload (Rust changes rebuild and restart it)
npm run check          # svelte-check (types + a11y)
npm test               # TS unit tests: tests/*.test.mts
npm run test:rust      # cargo test (ssh normalisation, config parsing, UTF-8 decoding, SFTP against the
                       # local sftp-server and a fake `ssh`, git / rg parsing)
npm run build          # frontend only (vite)
```

Vite allows **one dev server per project**. While `tauri dev` runs, use its server on port 1420 for the
preview as well, and note that editing any served file (including `preview.html`) reloads the app's webview.

### Preview harness

`preview.html` mounts the real frontend with `@tauri-apps/api/mocks` and fake data (hosts, tunnels in every
state, a terminal with sample output), so UI work and end-to-end checks run in a normal browser or headless
Chrome. With the dev server running, open `http://localhost:1420/preview.html?…`:

| Parameter | Effect |
|---|---|
| `view=term` / `view=tunnels` | active tab of the selected host |
| `theme=light` / `dark` | force a theme |
| `platform=macos` | macOS layout plus mock traffic lights at the configured position |
| `edit=1` / `e` / `f` | open the tunnel editor (`e`: custom ssh command, `f`: local command) |
| `exit=<code>` | make tab `t1`'s pty exit with that code |
| `fail=<host>` [`&failn=N`] | every ssh spawn to the host fails with exit 255 (only the first N) |
| `echo=1` | the mock pty echoes input |
| `history=1` | tab `t1` has saved scrollback |
| `split=1` | `t1` and `t2` are panes of one tab |
| `minimal=1` | only tab `t1` and no tunnels (the README / site screenshot) |
| `test=keys` / `ime` / `links` / `menu` / `drag` / `title` / `input` / `zoom` / `split` / `files` | scripted checks that append JSON results to the DOM |
| `test=reconnect` with `exit=42` or `fail=gpu-node-01&failn=8` | inline prompt and Enter retry scope (`#reconnecttest`, allow 20 s for retries) |
| `test=selection` | OSC 777, clipboard ordering and reconnect checks (`#selectiontest`); keep the page focused, or enable CDP `Emulation.setFocusEmulationEnabled` in headless Chrome |
| `report=<ms>` | dump host reconnect state, spawn timings, `app.problems` and app-icon calls after that time |
| `files=1` | open the file panel (mock tree under `/home/dev/projects/diffusion`) |
| `open=<name>` [`&tab=changes`/`history`] | open that file of the mock tree in the viewer |
| `filesfail=<host>` | every file request to the host fails with a permission error |
| `test=files` | scripted file-browser check (lazy start, tree, viewer, fuzzy find, lazy git, sync, cd) |

Example: `google-chrome --headless=new --virtual-time-budget=100000 --dump-dom
"http://localhost:1420/preview.html?view=term&fail=gpu-node-01&report=90000"` runs the full reconnect schedule
in virtual time.

### Gotchas

- **Version alignment** — the Tauri CLI refuses mismatched minor versions between the `tauri` crate and
  `@tauri-apps/api` (plus the plugin crates and their npm packages). Upgrade them together.
- **Rust version** — `rust-version` in `Cargo.toml` is set so the resolver
  (`CARGO_RESOLVER_INCOMPATIBLE_RUST_VERSIONS=fallback`) picks crates that build with the toolchain in use.
- **xterm 6** — `windowsMode` is untyped but functional (see above). Its built-in scrollbar is styled through
  the `scrollbarSlider*` theme keys. Synthetic `KeyboardEvent`s need `keyCode` for xterm to act on them.
  On macOS WKWebView, direct-commit CJK IME punctuation with Shift (or key rollover) hits `_keyDownSeen`
  gating in `_inputEvent` because WebKit fires `input` before `keydown(229)`; `ImeInputGuard` in
  `src/lib/keys.ts` recovers these dropped `insertText` commits without touching xterm internals.
- **WebGL** on machines without a GPU (VMs, remote X) runs in software. It works, but don't judge rendering
  performance there.
- **Linux startup stall** — GTK's application registration waits up to 25 s on a broken
  `xdg-desktop-portal`; this is environmental, not sshy.
- **Capabilities** — new window APIs need permissions in `capabilities/default.json` (e.g.
  `core:window:allow-destroy` is required because the close handler saves state first).
- **Windows** — the code builds and is packaged in CI, but is not exercised by tests; stopping a tunnel only
  ends its main process (the Job object cleans up the rest when sshy exits).

## Release process

1. Bump the version in `src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` (+ the `sshy` entry in
   `Cargo.lock`) and `package.json` (+ `package-lock.json`).
2. Commit, push `main`, then push a tag `vX.Y.Z`.
3. `release.yml` builds on macOS (universal `.dmg`, ad-hoc signed, not notarized), Ubuntu 22.04 (`.AppImage`,
   `.deb`) and Windows (NSIS installer + portable zip of the release `sshy.exe`), renames the outputs to stable
   names (`sshy-macos-universal.dmg`, `sshy-linux-x86_64.AppImage`, `sshy-linux-amd64.deb`,
   `sshy-windows-x64-setup.exe`, `sshy-windows-x64-portable.zip`) and publishes a GitHub release. The website
   and README link to `releases/latest/download/<name>`, so keep those names stable.
4. `pages.yml` deploys `site/` on every push to `main` that touches it. The site uses the same light tokens
   as the app. There is a single screenshot, `site/assets/screenshot.webp`, shared by the README and the site's
   hero: one terminal tab and the host list, no tunnels. Render it from
   `preview.html?view=term&minimal=1&theme=light&platform=macos` in headless Chrome with
   `--force-device-scale-factor=2 --window-size=1280,887` (an 800 px viewport), crop to 2560×1600 and save as
   WebP. Re-render it whenever the UI changes, and bump the `?v=` query on the hero `<img>` so browsers don't
   keep showing the cached copy (Pages serves `max-age=600`).

macOS runners are sometimes unavailable ("not acquired by Runner"); re-run the failed job instead of
re-tagging.

## Conventions

- Keep the app minimal: terminal, ssh, tunnels, a read-only file browser (no editing). Features that need a remote agent are out of scope.
- Delegate to the system `ssh`; don't add an SSH library.
- Logic worth testing goes into a pure module in `src/lib/` with tests in `tests/`, or into Rust unit tests.
- UI follows the token system in `app.css` (no hard-coded colours that break dark mode); check both themes (and
  `platform=macos`) in the preview harness.
