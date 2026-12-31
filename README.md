# sshy

**A tiny SSH terminal that keeps your tunnels alive.**

sshy reads your `~/.ssh/config`, opens terminals in tabs, and supervises your tunnels — reconnecting
everything after your laptop wakes up. It is the terminal + SSH part of a big IDE,
and nothing else.

**[Website](https://ashawkey.github.io/sshy/) · [Download the latest release](https://github.com/ashawkey/sshy/releases/latest)**

![sshy](site/assets/screenshot.webp)

- **Your ssh config, as is** — every `Host` in `~/.ssh/config` (and `Include`d files) appears in the
  sidebar. Connections use your system `ssh`, so keys, agents, `ProxyJump` and 2FA prompts all just work.
- **Tabs per server** — pick a host, get browser-style terminal tabs. Titles follow the running command,
  like VS Code.
- **Persistent tunnels** — local / remote forwards, or any command, kept running in the background and
  restarted on failure.
- **File browser** — a panel per host (and this computer) with previews of code, Markdown, notebooks,
  CSV, images, video, audio and PDF, fuzzy file finding, content search, git changes and history, and
  uploads / downloads over SFTP. It connects only when you open it.
- **Survives sleep** — after the system wakes up, tunnels restart immediately and terminals reconnect.
- **Picks up where you left off** — open tabs and their scrollback are restored when you reopen sshy.
- **Small** — a few MB, with light and dark themes that follow your system.

## Install

| Platform | File | |
|---|---|---|
| Windows | [`sshy-windows-x64-portable.zip`](https://github.com/ashawkey/sshy/releases/latest/download/sshy-windows-x64-portable.zip) | portable: unzip anywhere, run `sshy.exe` |
| Windows | [`sshy-windows-x64-setup.exe`](https://github.com/ashawkey/sshy/releases/latest/download/sshy-windows-x64-setup.exe) | installer |
| macOS (Apple Silicon + Intel) | [`sshy-macos-universal.dmg`](https://github.com/ashawkey/sshy/releases/latest/download/sshy-macos-universal.dmg) | |
| Linux | [`sshy-linux-x86_64.AppImage`](https://github.com/ashawkey/sshy/releases/latest/download/sshy-linux-x86_64.AppImage) | any distribution |
| Debian / Ubuntu | [`sshy-linux-amd64.deb`](https://github.com/ashawkey/sshy/releases/latest/download/sshy-linux-amd64.deb) | |

### macOS

Open the `.dmg` and drag **sshy** into Applications. The app is not notarized by Apple, so before the
first launch remove the quarantine flag:

```sh
xattr -cr /Applications/sshy.app
```

Without this, macOS reports the app as "damaged". (Alternatively, right-click the app → **Open** once.)

### Windows

Windows 10/11 already include everything sshy needs: the OpenSSH client and the WebView2 runtime. The
builds are unsigned, so SmartScreen may warn on first launch — choose **More info → Run anyway**.

### Linux

```sh
chmod +x sshy-linux-x86_64.AppImage && ./sshy-linux-x86_64.AppImage
# or, on Debian / Ubuntu
sudo apt install ./sshy-linux-amd64.deb
```

### Requirements

- An OpenSSH client (`ssh`) on your `PATH` — built into macOS, Windows 10/11 and most Linux distributions.
- For **tunnels**: key-based login (a key without a passphrase, or one loaded into `ssh-agent`). Tunnels run
  in the background where nobody can type a password; see [Troubleshooting](#troubleshooting). Terminals can
  use passwords and 2FA normally.

## Using sshy

### Hosts and terminals

The sidebar has three groups:

- **Local** — a terminal on this machine (your login shell; PowerShell on Windows).
- **Connected** — hosts with terminal tabs open.
- **Other hosts** — the rest of your ssh config.

Click a host to open a terminal, or to return to its tabs. Each host keeps its own tabs; add more with **+**.
Only concrete aliases are listed — a `Host *.corp` pattern is not a host you can click.

Drag hosts to reorder them (or focus one and press `Alt+↑` / `Alt+↓`); the order is remembered. Type in
**Filter hosts** to search by alias or hostname, and switch between system / light / dark theme with the button
at the bottom of the sidebar.

Tab titles show what is running — `python`, `htop`, `vim` — and the current directory while the shell is
idle. Hover over a tab for its full title.

### Persistent commands: tunnels, port forwarding and more

Open the **Persistent commands** tab (the first tab, with the ⇄ icon) and click **New**:

| Type | Runs | Example |
|---|---|---|
| Local forward | `ssh -L` | `localhost:8888` on your machine → the server's `localhost:8888` (e.g. Jupyter) |
| Remote forward | `ssh -R` | the server's port 9000 → `localhost:3000` on your machine |
| Custom command | anything | `autossh …`, `cloudflared …`, your own `ssh` one-liner, or a local `npm run dev` |

The editor shows the exact command that will run. Custom commands run on this computer, with no shell in between
(use `sh -c '…'` for pipes or `cd`); leave the host empty for a purely local command — it is listed under
**This computer** and, unlike tunnels, is not restarted after the system wakes up. Otherwise `{host}` is
replaced with the selected host. For `ssh` commands sshy drops `-f` (it has to own the process to supervise it), adds `-N` when there is
no remote command, and adds keep-alive and fail-fast options unless you set them yourself — so an existing
`ssh -f -N -L 8888:localhost:8888 myhost` can be pasted as is.

**Local or remote?** To make a port on *your machine* reach a service on (or behind) the server — the usual
case, `localhost:port` → `server:port` — use **Local forward**. **Remote forward** is the reverse: it opens a
port on the *server* that leads back to your machine.

**Tunnels that depend on each other.** If a tunnel only works through another one — say a port forward to a
host you can only reach through a first tunnel — set **Start after** to that tunnel. It then waits
("waiting for <name>") until the other tunnel is running, and when that tunnel drops or reconnects after
sleep, it is restarted after it again. Chains work; circular dependencies are rejected.

Each tunnel shows its state (running, connecting, waiting, retrying with a countdown, stopped), ssh's last
error and a log. Running local forwards get an **Open in browser** button. While a tunnel's switch is on, sshy restarts it
whenever it exits (after 1, 5 and 10 seconds), restarts it right after the system wakes up, and starts it again
with the app. If the third retry fails too, it stops with the error and waits for you to press **Restart**.

### Files

The **Files** button at the right of the tab bar (`Mod+O`) opens a panel next to the terminals. Each host has
one file tree, shared by all of its tabs; this computer has one too. File connections open on demand,
including when validating a file path you hover over in a terminal. A host's file connection closes a
couple of minutes after you stop using it and leave its panel.

- **Go to the terminal's directory** (the ⌖ button, `Mod+J`) points the tree at the focused terminal's working
  directory. The other way round, a folder's menu has **cd here in terminal** and **New terminal here**.
- Click a file to preview it over the terminals (Esc closes): highlighted code, rendered Markdown and Jupyter
  notebooks, CSV tables, images, video, audio and PDF. Text previews stop at 512 KB; anything else can be
  opened with the system's default app (remote files are copied over first). `Mod+F` finds in the file,
  `:42` jumps to line 42.
- **Find file** (`Mod+P`) matches paths under the folder fuzzily (`git ls-files` in a repository).
  **Search** looks inside files with ripgrep, or grep where `rg` is not installed.
- **Git** runs only when you ask: **Check** lists staged, changed and untracked files and marks them in the
  tree; a file's **Changes** and **History** tabs show its diff against HEAD and its commits.
- **Upload** by dragging files from your desktop onto a folder (or with the folder's menu); **Download**
  from a file's or folder's menu. Uploads and downloads replace existing files after asking. If a server
  cannot replace a file atomically, sshy refuses the overwrite rather than deleting the original first.

The file browser runs without prompts (`BatchMode=yes`), like tunnels: it needs key-based login. It shares one
ssh connection per host (a ControlMaster under `/tmp/sshy-<uid>/`, except on Windows, or yours if your ssh
config sets `ControlPath`).

### Alerts

When a persistent command gives up, or a host's terminals stop reconnecting, sshy marks its app icon with the
number of problems: a red badge on the Dock icon on macOS, a red dot on the taskbar button on Windows, and a
count on the launcher icon on Linux docks that support it. If sshy isn't in front at that moment, it also asks
for attention — the Dock icon bounces once on macOS, the taskbar button flashes on Windows, and the window is
marked urgent on Linux. The mark goes away once the problem is fixed.

### Reconnecting

When an ssh connection drops, sshy reconnects that host's terminals by itself, after 1, 5 and 10 seconds. The
terminal shows ssh's error message, a countdown and **Reconnect now**. After 3 failed retries sshy stops and
the host's tab count turns red in the sidebar. Press **Enter** in any waiting terminal to reconnect all waiting
sessions on that host. Waking from sleep or regaining the network runs any pending retry right away without
restarting hosts that already stopped.

If you end a session yourself (`exit`), the tab stays open. Press **Enter** to reconnect just that session
or restart a local shell.

### Sessions and history

Open tabs, their titles, working directories, the sidebar layout and each terminal's scrollback (the last 3000
lines) are saved and restored the next time you start sshy, and ssh tabs reconnect automatically. A shell that
is restarted or reconnected starts in the directory it was last in (for ssh tabs, the one shown in the prompt;
skipped for hosts with a `RemoteCommand`). Programs that were running on the server are not restored — use
`tmux` or `screen` on the server for that.

## Keyboard shortcuts

`Mod` is `⌘` on macOS and `Ctrl+Shift` on Windows and Linux (so plain `Ctrl+W` and `Ctrl+T` still reach your
shell).

| Action | Keys |
|---|---|
| New terminal tab | `Mod+T` |
| Split right / split down | `⌘D` / `⇧⌘D` (macOS), `Ctrl+Shift+D` / `Ctrl+Shift+E` |
| Move between split panes | `Mod+Alt+←/→/↑/↓` |
| Close pane (the tab with its last pane) | `Mod+W` |
| Next / previous tab | `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Mod+]` / `Mod+[` |
| Jump to tab (1 = Persistent commands, 9 = last) | `Mod+1` … `Mod+9` |
| Find in terminal (in the file viewer: find in file) | `Mod+F` |
| Show / hide files | `Mod+O` |
| Find file | `Mod+P` |
| Files: go to the terminal's directory | `Mod+J` |
| Quick switcher (tabs, hosts, persistent commands) | `Mod+K` |
| Larger / smaller / default font size | `Ctrl+=` / `Ctrl+-` / `Ctrl+0` (`⌘` on macOS) |
| Copy / paste (Windows, Linux) | `Ctrl+Shift+C` / `Ctrl+Shift+V` |
| Copy / paste (macOS) | `⌘C` / `⌘V` |
| Start / end of line (macOS) | `⌘←` / `⌘→` |
| Delete to start of line (macOS) | `⌘⌫` |
| Previous / next word (macOS) | `⌥←` / `⌥→` |
| New line without submitting (Claude Code, Codex, …) | `Shift+Enter` |
| Reorder hosts | drag, or `Alt+↑` / `Alt+↓` |

Hover over a file path or web link in the terminal to see its destination in the tab bar. **Shift+click** a
file path to preview it (including the line number if given), or right-click and choose **Preview File**.
Web links still open in your browser with a single click.

Programs in the terminal (tmux, vim, …) can copy to your clipboard with OSC 52.

**Full-screen editors.** In editors that announce the private OSC 777 selection protocol, such as `ji`,
`⌘C` or `Ctrl+Shift+C` can copy the original text, including tabs and lines outside the viewport.
Run `ji file` locally or over SSH; no environment forwarding is required. `Ctrl+C` still goes to the editor.
With editing shortcuts enabled, `⌘A` selects all, `⌘S` saves, `⌘F` searches in the editor, and `⌘Z` / `⇧⌘Z`
undo / redo. If the editor provides its own right-click menu, **Shift+right-click** opens sshy's menu instead.
Exiting the editor restores sshy's usual shortcuts. In `ji`, `TERM_SELECTION=0 ji file` disables the extension;
`TERM_SELECTION=1` also sends automatic selection snapshots into the terminal output and isn't needed by sshy.

A tab can hold several terminals side by side: split it with the buttons at the right of the tab bar, drag a
divider to resize, or drag another tab onto an edge of a pane to move it into the split.

## Where sshy keeps its data

| | Linux | macOS | Windows |
|---|---|---|---|
| Tunnels (`tunnels.json`) | `~/.config/dev.sshy.app/` | `~/Library/Application Support/dev.sshy.app/` | `%APPDATA%\dev.sshy.app\` |
| Layout and scrollback (`store/`) | `~/.local/share/dev.sshy.app/` | `~/Library/Application Support/dev.sshy.app/` | `%APPDATA%\dev.sshy.app\` |

sshy never modifies `~/.ssh/config`. To start fresh, quit sshy and delete these folders.

## Troubleshooting

**A tunnel fails with `Permission denied`.** Tunnels run non-interactively (`BatchMode=yes`), so
password logins and passphrase prompts can't work there. Load your key into the agent with `ssh-add` (on macOS,
`ssh-add --apple-use-keychain` plus `UseKeychain yes` in your ssh config), or use a key without a passphrase.

**A tunnel fails with `Address already in use`.** Another program already uses that local port. Pick another
port or stop that program.

**macOS says sshy "is damaged and can't be opened".** Run `xattr -cr /Applications/sshy.app` (see
[Install](#macos)).

**A host from my ssh config is missing.** Only concrete aliases are listed, not `Host *` patterns or `Match`
blocks. Edit the config and click ↻ next to the host list to reload it.

**Linux: the window takes about 25 seconds to appear.** GTK waits for the desktop portal
(`xdg-desktop-portal`) at startup; if that service is broken in your session, every GTK app stalls the same
way. Check `systemctl --user status xdg-desktop-portal`; often running
`systemctl --user import-environment DISPLAY XAUTHORITY` and restarting the portal fixes it.

**A custom command can't find its program (e.g. `autossh`).** sshy takes `PATH` from your login shell at
startup; make sure your shell profile puts the program on `PATH`.

## Building from source

```sh
npm install
npm run tauri dev     # run in development
npm run tauri build   # bundle for the current OS
```

You need Node 22+, stable Rust and, on Linux, the WebKitGTK development packages. See
[AGENTS.md](AGENTS.md) for the architecture, development workflow and release process.
