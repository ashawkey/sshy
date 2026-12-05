import { Image } from "@tauri-apps/api/image";
import { getCurrentWindow, UserAttentionType } from "@tauri-apps/api/window";

/** Things that went wrong and now wait for the user: enabled persistent
 *  commands that gave up (`error`) and hosts whose reconnects gave up. This is
 *  the number shown on the app icon. */
export function problemCount(
  tunnels: { id: string; enabled: boolean }[],
  statuses: Record<string, { state: string } | undefined>,
  hostConn: Record<string, { state: string } | undefined>,
): number {
  const tunnelErrors = tunnels.filter((t) => t.enabled && statuses[t.id]?.state === "error").length;
  const hostErrors = Object.values(hostConn).filter((c) => c?.state === "failed").length;
  return tunnelErrors + hostErrors;
}

/** 16×16 red dot for the Windows taskbar overlay (Windows has no badge count). */
function redDot(): Promise<Image> {
  const n = 16;
  const rgba = new Uint8Array(n * n * 4);
  for (let y = 0; y < n; y++) {
    for (let x = 0; x < n; x++) {
      const d = Math.hypot(x + 0.5 - n / 2, y + 0.5 - n / 2);
      const a = Math.max(0, Math.min(1, n / 2 - d)); // anti-aliased edge
      rgba.set([0xe8, 0x11, 0x23, Math.round(a * 255)], (y * n + x) * 4);
    }
  }
  return Image.new(rgba, n, n);
}

/**
 * Reflects the problem count on the app icon, per OS:
 * - macOS: red badge with the count on the Dock icon; a new problem bounces it once.
 * - Windows: red dot overlay on the taskbar button; a new problem flashes the
 *   button (orange) until the window is focused.
 * - Linux: launcher badge where supported (Unity/GNOME docks); a new problem
 *   sets the window's urgency hint (taskbar highlight).
 * Attention is only requested while the window is not focused.
 */
export class IconAlert {
  private shown = 0;
  private focused = true;
  private dot: Promise<Image> | null = null;
  private win = getCurrentWindow();
  private platform: string;

  constructor(platform: string) {
    this.platform = platform;
    void this.win.isFocused().then((f) => (this.focused = f)).catch(() => {});
    void this.win
      .onFocusChanged(({ payload }) => {
        this.focused = payload;
        if (payload) void this.win.requestUserAttention(null).catch(() => {});
      })
      .catch(() => {});
  }

  update(count: number) {
    if (count === this.shown) return;
    const grew = count > this.shown;
    this.shown = count;
    if (this.platform === "windows") {
      if (count) {
        this.dot ??= redDot();
        void this.dot.then((img) => this.win.setOverlayIcon(img)).catch(() => {});
      } else {
        void this.win.setOverlayIcon(undefined).catch(() => {});
      }
    } else {
      void this.win.setBadgeCount(count || undefined).catch(() => {});
    }
    if (grew && !this.focused) {
      const type =
        this.platform === "macos" ? UserAttentionType.Informational : UserAttentionType.Critical;
      void this.win.requestUserAttention(type).catch(() => {});
    } else if (!count) {
      void this.win.requestUserAttention(null).catch(() => {});
    }
  }
}
