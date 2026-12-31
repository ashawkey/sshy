/** File browser actions shared by the panel, search, git view and viewer. */
import { open as openDialog, save as saveDialog, ask } from "@tauri-apps/plugin-dialog";
import { revealItemInDir } from "@tauri-apps/plugin-opener";
import { writeText } from "@tauri-apps/plugin-clipboard-manager";
import { app, LOCAL, type MenuItem } from "./app.svelte";
import { files as api, type FileEntry } from "./api";
import { errText } from "./files.svelte";
import { baseName, joinPath, parentPath, tildePath } from "./paths";

const isMac = navigator.userAgent.includes("Mac");

export function copyText(text: string) {
  void writeText(text).catch(() => {});
}

export function openFile(host: string, path: string, line?: number, tab?: "file" | "changes" | "history") {
  app.files.openViewer({ host, path, line, tab });
}

export async function openWithSystem(host: string, path: string) {
  try {
    await api.openLocal(host, path);
  } catch (e) {
    app.showToast(errText(e));
  }
}

export async function reveal(path: string) {
  await revealItemInDir(path).catch((e) => app.showToast(errText(e)));
}

/** Download remote files / folders to this computer (asks where). */
export async function download(host: string, paths: string[], dirs: boolean) {
  if (!paths.length) return;
  try {
    if (paths.length === 1 && !dirs) {
      const dest = await saveDialog({ defaultPath: baseName(paths[0]), title: "Download" });
      if (!dest) return;
      const dir = parentPath(dest);
      if (!dir) return;
      const name = baseName(dest);
      // The native dialog confirms overwrites of existing files. Don't grant
      // blanket approval if the selected destination was new.
      const approved = await api.exists(LOCAL, dir, [name]);
      app.files.transfer(host, "down", host, LOCAL, paths, dir, name, approved);
      return;
    }
    const dir = await openDialog({ directory: true, title: `Download ${paths.length === 1 ? baseName(paths[0]) : `${paths.length} items`} into…` });
    if (typeof dir !== "string") return;
    const approved = await approveTransfer(LOCAL, dir, paths.map(baseName));
    if (approved) app.files.transfer(host, "down", host, LOCAL, paths, dir, null, approved);
  } catch (e) {
    app.showToast(errText(e));
  }
}

/** Confirm all conflicts once. Only explicitly approved names may be replaced. */
async function approveTransfer(host: string, dir: string, names: string[]): Promise<string[] | null> {
  const seen = new Set<string>();
  for (const name of names) {
    if (seen.has(name)) throw new Error(`Multiple items have the same destination: ${name}`);
    seen.add(name);
  }
  const existing: string[] = [];
  for (let i = 0; i < names.length; i += 1000) {
    existing.push(...await api.exists(host, dir, names.slice(i, i + 1000)));
  }
  if (existing.length && !(await confirmReplace(existing, baseName(dir)))) return null;
  return existing;
}

async function confirmReplace(existing: string[], dirName?: string): Promise<boolean> {
  const list = existing.slice(0, 5).join(", ") + (existing.length > 5 ? ` and ${existing.length - 5} more` : "");
  const where = dirName ? ` in ${dirName}` : "";
  return ask(`${list} already exist${existing.length === 1 ? "s" : ""}${where}. Replace?`, { title: "Replace", kind: "warning" });
}

/** Upload local files / folders (`localPaths`, or picked) into `dir` on `host`. */
export async function upload(host: string, dir: string, localPaths?: string[], folders = false) {
  try {
    let paths = localPaths;
    if (!paths) {
      const picked = await openDialog({ multiple: true, directory: folders, title: `Upload into ${baseName(dir)}` });
      if (!picked) return;
      paths = Array.isArray(picked) ? picked : [picked];
    }
    if (!paths.length) return;
    const names = paths.map(baseName);
    const approved = await approveTransfer(host, dir, names);
    if (!approved) return;
    const f = app.files.of(host);
    const destPaths = names.map((name) => joinPath(dir, name));
    const what = paths.length === 1 ? names[0] : `${paths.length} items`;
    const verb = host === LOCAL ? "Copied" : "Uploaded";
    app.files.transfer(host, "up", LOCAL, host, paths, dir, null, approved, (ok) => {
      void f.reloadFolder(dir, ok).then(() => {
        if (ok) app.files.markUploaded(host, dir, destPaths);
      });
      if (ok) app.showToast(`${verb} ${what} → ${tildePath(dir, f.home)}`);
    });
  } catch (e) {
    app.showToast(errText(e));
  }
}

/** Context-menu items for one or more entries. */
export function entryMenu(host: string, entry: FileEntry, selected: FileEntry[]): MenuItem[] {
  const f = app.files.of(host);
  const local = host === LOCAL;
  const multi = selected.length > 1 && selected.some((s) => s.path === entry.path);
  if (multi) {
    return [
      ...(local
        ? []
        : [{ id: "dl", label: `Download ${selected.length} items…`, icon: "download", run: () => void download(host, selected.map((s) => s.path), true) }]),
      { id: "copy-paths", label: "Copy paths", icon: "copy", run: () => copyText(selected.map((s) => s.path).join("\n")) },
      { id: "clear", label: "Clear selection", icon: "close", sep: true, run: () => f.clearSelection() },
    ];
  }
  const items: MenuItem[] = [];
  if (entry.dir) {
    items.push(
      { id: "root", label: "Open as root", icon: "folderOpen", run: () => void f.setRoot(entry.path) },
      { id: "cd", label: "cd here in terminal", icon: "command", run: () => app.cdInTerminal(host, entry.path) },
      { id: "term", label: "New terminal here", icon: "terminal", run: () => app.newTabIn(host, entry.path) },
      { id: "up", label: local ? "Copy files here…" : "Upload files here…", icon: "upload", sep: true, run: () => void upload(host, entry.path) },
      { id: "upd", label: local ? "Copy folder here…" : "Upload folder here…", icon: "upload", run: () => void upload(host, entry.path, undefined, true) },
      { id: "mkdir", label: "New folder…", icon: "folderPlus", run: () => app.files.startMkdir(host, entry.path) },
    );
    if (!local) items.push({ id: "dl", label: "Download folder…", icon: "download", run: () => void download(host, [entry.path], true) });
    items.push({ id: "git", label: "Check git status here", icon: "git", sep: true, run: () => {
      f.view = "git";
      void f.checkGit(entry.path);
    } });
  } else {
    items.push(
      { id: "open", label: "Open", icon: "eye", run: () => openFile(host, entry.path) },
      { id: "sys", label: "Open with default app", icon: "external", run: () => void openWithSystem(host, entry.path) },
      { id: "changes", label: "Show changes", icon: "git", sep: true, run: () => openFile(host, entry.path, undefined, "changes") },
      { id: "history", label: "File history", icon: "history", run: () => openFile(host, entry.path, undefined, "history") },
    );
    if (!local) items.push({ id: "dl", label: "Download…", icon: "download", sep: true, run: () => void download(host, [entry.path], false) });
    const parent = parentPath(entry.path);
    if (parent) items.push({ id: "cd", label: "cd to its folder in terminal", icon: "command", sep: local, run: () => app.cdInTerminal(host, parent) });
  }
  if (local) items.push({ id: "reveal", label: isMac ? "Reveal in Finder" : "Show in file manager", icon: "folder", sep: true, run: () => void reveal(entry.path) });
  items.push(
    { id: "copy-path", label: "Copy path", icon: "copy", sep: !local, run: () => copyText(entry.path) },
    { id: "copy-name", label: "Copy name", icon: "copy", run: () => copyText(entry.name) },
  );
  return items;
}
