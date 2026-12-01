import "@xterm/xterm/css/xterm.css";
import "./app.css";
import { mount } from "svelte";
import App from "./App.svelte";
import { applyTheme, loadTheme } from "./lib/theme";

applyTheme(loadTheme());
// Set the platform before the first paint so macOS window-control spacing
// never flashes; the backend confirms it later in app.init().
const ua = navigator.userAgent;
document.documentElement.dataset.platform = /Mac/.test(ua) ? "macos" : /Windows/.test(ua) ? "windows" : "linux";

export default mount(App, { target: document.getElementById("app")! });
