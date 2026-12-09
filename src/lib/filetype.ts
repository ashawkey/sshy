/** File-type helpers for the file browser: highlight.js language and icon. */

const LANG_BY_EXT: Record<string, string> = {
  ts: "typescript", tsx: "typescript", mts: "typescript", cts: "typescript",
  js: "javascript", jsx: "javascript", mjs: "javascript", cjs: "javascript",
  json: "json", jsonc: "json", json5: "json", ipynb: "json", geojson: "json",
  py: "python", pyi: "python", pyw: "python",
  rs: "rust", go: "go", java: "java", kt: "kotlin", kts: "kotlin", scala: "scala", swift: "swift",
  c: "c", h: "c", cc: "cpp", cpp: "cpp", cxx: "cpp", hpp: "cpp", hh: "cpp", hxx: "cpp", cu: "cpp", cuh: "cpp",
  m: "objectivec", mm: "objectivec", cs: "csharp", fs: "fsharp",
  rb: "ruby", php: "php", pl: "perl", pm: "perl", lua: "lua", r: "r", jl: "julia", dart: "dart",
  ex: "elixir", exs: "elixir", erl: "erlang", hs: "haskell", ml: "ocaml", clj: "clojure",
  sh: "bash", bash: "bash", zsh: "bash", fish: "bash", ksh: "bash", ps1: "powershell", psm1: "powershell",
  bat: "dos", cmd: "dos",
  html: "xml", htm: "xml", xml: "xml", svg: "xml", xhtml: "xml", plist: "xml", vue: "xml", svelte: "xml",
  css: "css", scss: "scss", sass: "scss", less: "less",
  md: "markdown", markdown: "markdown", mdx: "markdown", rst: "plaintext", tex: "latex",
  yaml: "yaml", yml: "yaml", toml: "ini", ini: "ini", cfg: "ini", conf: "ini", properties: "properties", env: "bash",
  sql: "sql", graphql: "graphql", gql: "graphql", proto: "protobuf",
  diff: "diff", patch: "diff", dockerfile: "dockerfile", cmake: "cmake", gradle: "gradle", nix: "nix",
  tf: "ini", hcl: "ini", vim: "vim", nginx: "nginx", glsl: "glsl", vert: "glsl", frag: "glsl",
};

const LANG_BY_NAME: Record<string, string> = {
  dockerfile: "dockerfile", containerfile: "dockerfile", makefile: "makefile", gnumakefile: "makefile",
  "cmakelists.txt": "cmake", ".bashrc": "bash", ".zshrc": "bash", ".profile": "bash", ".bash_profile": "bash",
  ".gitconfig": "ini", ".gitignore": "bash", ".dockerignore": "bash", ".env": "bash", "nginx.conf": "nginx",
  "cargo.lock": "ini", "pipfile": "ini", gemfile: "ruby", rakefile: "ruby", vagrantfile: "ruby", justfile: "makefile",
};

export function extOf(name: string): string {
  const i = name.lastIndexOf(".");
  return i > 0 ? name.slice(i + 1).toLowerCase() : "";
}

/** highlight.js language for a file name (null: plain text). */
export function languageFor(name: string): string | null {
  const lower = name.toLowerCase();
  if (LANG_BY_NAME[lower]) return LANG_BY_NAME[lower];
  if (lower.startsWith("dockerfile.") || lower.endsWith(".dockerfile")) return "dockerfile";
  if (lower.startsWith(".env.")) return "bash";
  return LANG_BY_EXT[extOf(name)] ?? null;
}

export function isMarkdown(name: string): boolean {
  return ["md", "markdown", "mdx"].includes(extOf(name));
}

export function csvDelimiter(name: string): string | null {
  const e = extOf(name);
  return e === "csv" ? "," : e === "tsv" || e === "tab" ? "\t" : null;
}

export function isNotebook(name: string): boolean {
  return extOf(name) === "ipynb";
}

/** Icon name (see Icon.svelte) for a file. */
export function fileIcon(name: string, dir: boolean): string {
  if (dir) return "folder";
  const e = extOf(name);
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "avif", "svg", "tif", "tiff", "heic"].includes(e)) return "image";
  if (["mp4", "m4v", "webm", "ogv", "mov", "mkv", "avi", "mp3", "wav", "ogg", "oga", "opus", "flac", "m4a", "aac"].includes(e)) return "media";
  if (["zip", "gz", "tgz", "bz2", "xz", "zst", "7z", "rar", "tar"].includes(e)) return "archive";
  if (languageFor(name) || ["txt", "log", "csv", "tsv", "pdf"].includes(e)) return "fileText";
  return "file";
}

export function formatSize(n: number): string {
  if (n < 1024) return `${n} B`;
  const units = ["KB", "MB", "GB", "TB"];
  let v = n / 1024;
  let i = 0;
  while (v >= 1024 && i < units.length - 1) {
    v /= 1024;
    i++;
  }
  return `${v < 10 ? v.toFixed(1) : Math.round(v)} ${units[i]}`;
}

/** Seconds since the epoch → short relative / absolute date. */
export function formatTime(sec: number, now = Date.now()): string {
  if (!sec) return "";
  const d = new Date(sec * 1000);
  const ago = (now - d.getTime()) / 1000;
  if (ago < 60) return "just now";
  if (ago < 3600) return `${Math.floor(ago / 60)} min ago`;
  if (ago < 86400) return `${Math.floor(ago / 3600)} h ago`;
  if (ago < 86400 * 30) return `${Math.floor(ago / 86400)} d ago`;
  return d.toISOString().slice(0, 10);
}
