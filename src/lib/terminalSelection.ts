import type { KeyLike } from "./keys";

// Optional OSC 777 selection profile. Applications can request only these
// fixed actions, never supply keys to inject or request a clipboard read.
const COPY_KEY = "\x1b[99;6u";
const LIMIT = 1024 * 1024;
const LARGE = Symbol("large");

type Profile = {
  editKeys: boolean;
  appMenu: boolean;
  copyKey: boolean;
  text: string | typeof LARGE;
};

function decode(payload: string): Profile["text"] {
  if (payload.length > 4 * Math.ceil(LIMIT / 3)) return LARGE;
  try {
    const raw = atob(payload);
    if (raw.length > LIMIT) return LARGE;
    const bytes = Uint8Array.from(raw, (c) => c.charCodeAt(0));
    return new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch {
    return "";
  }
}

/** One instance per PTY. Only live alternate-screen output may enable it. */
export class TerminalSelection {
  profile: Profile | null = null;

  reset() {
    this.profile = null;
  }

  report(data: string, alternate: boolean): boolean {
    if (!alternate || !data.startsWith("selection;")) return false;
    const message = data.slice("selection;".length);
    if (message === "begin" || message === "begin;edit-keys") {
      this.profile = { editKeys: message !== "begin", appMenu: false, copyKey: false, text: "" };
      return true;
    }
    const p = this.profile;
    if (!p) return false;
    if (message === "end") this.reset();
    else if (message === "copy-key") {
      p.copyKey = true;
      p.text = "";
    } else if (message === "app-menu") p.appMenu = true;
    else if (message === "clear") p.text = "";
    else if (message === "large") p.text = LARGE;
    else if (message.startsWith("set;")) {
      // No cache is needed when Copy is ordered with other PTY input.
      if (!p.copyKey) p.text = decode(message.slice(4));
    } else return false;
    return true;
  }

  invalidate() {
    if (this.profile) this.profile.text = "";
  }

  get canCopy(): boolean {
    return !!(this.profile?.copyKey || this.profile?.text);
  }

  copy(native: string): { input: string } | { text: string } | { error: string } {
    if (native) return { text: native };
    if (this.profile?.copyKey) return { input: COPY_KEY };
    if (this.profile?.text === LARGE) return { error: "Selection exceeds 1 MiB" };
    if (this.profile?.text) return { text: this.profile.text };
    return { error: "No selection to copy" };
  }

  shortcut(e: KeyLike & { code?: string; isComposing?: boolean; repeat?: boolean }): string | null {
    if (!this.profile || e.isComposing || e.altKey || e.metaKey === e.ctrlKey) return null;
    const key = e.key.toLowerCase();
    if ((e.metaKey && !e.shiftKey) || (e.ctrlKey && e.shiftKey)) {
      // A physical KeyV can be an unrelated shortcut on another layout.
      const unidentified = !key || key === "unidentified";
      if (key === "c" || (unidentified && e.code === "KeyC")) return "copy";
      if (key === "v") return "paste";
    }
    if (!this.profile.editKeys) return null;
    if (e.shiftKey) return key === "z" ? "\x19" : null;
    switch (key) {
      case "s": return "\x13";
      case "a": return "\x01";
      case "f": return "\x06";
      case "z": return "\x1a";
      case "y": return "\x19";
      case "c": return e.repeat ? "" : "\x03";
      case "q": return e.ctrlKey ? (e.repeat ? "" : "\x11") : null;
      default: return null; // Home/End already use the terminal's cursor mode.
    }
  }
}
