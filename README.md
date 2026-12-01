# sshy

A deliberately tiny SSH terminal + tunnel manager (Tauri 2 + Svelte 5 + xterm.js).

**[Website](https://ashawkey.github.io/sshy/) · [Download](https://github.com/ashawkey/sshy/releases/latest)** — Windows (portable `.zip` or installer), macOS (universal `.dmg`), Linux (`.AppImage` / `.deb`).

![sshy](site/assets/tunnels.webp)

- Sidebar lists hosts from `~/.ssh/config` (with `Include`) plus a local terminal; collapsible.
- Each host has its own browser-style terminal tabs, plus a pinned **Tunnels** tab.
- Tunnels: local forward (`-L`), SOCKS (`-D`), remote forward (`-R`) or any custom command
  (`{host}` substituted). They are supervised: restarted with backoff on exit, force-restarted after
  system sleep/wake, and the enabled ones start with the app.
- Hosts are grouped into local / connected / other, and can be reordered by drag and drop.
- Tabs are titled like VS Code: the running command (or the prompt's directory when idle).
- Dropped ssh connections reconnect per host with backoff, showing ssh's error and a countdown;
  after 6 retries sshy stops and waits for you. Layout + scrollback are restored on restart.

All connections go through the system `ssh` binary, so your ssh config, agent, keys, ProxyJump etc. just work.

## Develop

Prerequisites: Node 18+, Rust (stable), and on Linux the WebKitGTK dev packages:

```sh
sudo apt install libwebkit2gtk-4.1-dev build-essential curl wget file libxdo-dev libssl-dev \
  libayatana-appindicator3-dev librsvg2-dev
```

```sh
npm install
npm run tauri dev       # run the app
npm run tauri build     # build a bundle for the current OS
```

`preview.html` renders the UI in a normal browser with mocked backend (`npx vite`, then open
`/preview.html?view=tunnels`), handy for styling work.

## Releasing

Push a tag like `v0.2.0` (keep `version` in `src-tauri/tauri.conf.json` in sync). The `Release` workflow builds
all three platforms and attaches them to a GitHub release with stable file names; the `Pages` workflow publishes
`site/` to GitHub Pages on every change.

## Shortcuts

macOS uses `Cmd`, Linux/Windows use `Ctrl+Shift` (so `Ctrl+W/T` still reach the shell).

| Action | Keys |
|---|---|
| New terminal tab | `Mod+T` |
| Close tab | `Mod+W` |
| Toggle sidebar | `Mod+B` |
| Next / previous tab | `Ctrl+Tab` / `Ctrl+Shift+Tab`, `Mod+]` / `Mod+[` |
| Jump to tab (1 = Tunnels, 9 = last) | `Mod+1..9` |
| Copy / paste (Linux, Windows) | `Ctrl+Shift+C` / `Ctrl+Shift+V` |
| Start / end of line, delete to line start (macOS) | `⌘←` / `⌘→`, `⌘⌫` |
| Previous / next word (macOS) | `⌥←` / `⌥→` |
| New line without submitting (e.g. Claude Code) | `Shift+Enter` |
| Reorder hosts in the sidebar | drag, or `Alt+↑` / `Alt+↓` |

## Data

Stored under the app's data/config dirs (e.g. `~/.config/dev.sshy.app` and `~/.local/share/dev.sshy.app` on Linux):
`tunnels.json`, `store/session.json`, `store/history/<tab>.txt`.
