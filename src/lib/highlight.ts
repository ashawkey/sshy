/** Syntax highlighting (highlight.js common languages + a few extras) and
 *  safe Markdown rendering for the file viewer. Loaded on first preview. */
import hljs from "highlight.js/lib/common";
import dockerfile from "highlight.js/lib/languages/dockerfile";
import cmake from "highlight.js/lib/languages/cmake";
import nginx from "highlight.js/lib/languages/nginx";
import powershell from "highlight.js/lib/languages/powershell";
import dos from "highlight.js/lib/languages/dos";
import protobuf from "highlight.js/lib/languages/protobuf";
import latex from "highlight.js/lib/languages/latex";
import julia from "highlight.js/lib/languages/julia";
import elixir from "highlight.js/lib/languages/elixir";
import erlang from "highlight.js/lib/languages/erlang";
import haskell from "highlight.js/lib/languages/haskell";
import ocaml from "highlight.js/lib/languages/ocaml";
import clojure from "highlight.js/lib/languages/clojure";
import fsharp from "highlight.js/lib/languages/fsharp";
import scala from "highlight.js/lib/languages/scala";
import dart from "highlight.js/lib/languages/dart";
import nix from "highlight.js/lib/languages/nix";
import glsl from "highlight.js/lib/languages/glsl";
import gradle from "highlight.js/lib/languages/gradle";
import vim from "highlight.js/lib/languages/vim";
import properties from "highlight.js/lib/languages/properties";
import { Marked, type Tokens } from "marked";

const extra = { dockerfile, cmake, nginx, powershell, dos, protobuf, latex, julia, elixir, erlang, haskell, ocaml, clojure, fsharp, scala, dart, nix, glsl, gradle, vim, properties };
for (const [name, lang] of Object.entries(extra)) hljs.registerLanguage(name, lang);

/** Above this many characters, code is shown without highlighting. */
export const MAX_HIGHLIGHT = 200_000;

export function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
}

/** Highlighted HTML for `code`, or escaped text when unknown / too large. */
export function highlight(code: string, lang: string | null): string {
  if (lang && code.length <= MAX_HIGHLIGHT && hljs.getLanguage(lang)) {
    try {
      return hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
    } catch {
      /* fall through */
    }
  }
  return escapeHtml(code);
}

/**
 * Split highlighted HTML into lines, closing and reopening the spans that
 * cross line ends, so each line can be rendered on its own.
 */
export function splitHighlightedLines(html: string): string[] {
  const out: string[] = [];
  const open: string[] = [];
  let cur = "";
  const re = /<span[^>]*>|<\/span>|\n/g;
  let last = 0;
  for (let m = re.exec(html); m; m = re.exec(html)) {
    cur += html.slice(last, m.index);
    last = m.index + m[0].length;
    if (m[0] === "\n") {
      out.push(cur + "</span>".repeat(open.length));
      cur = open.join("");
    } else if (m[0] === "</span>") {
      open.pop();
      cur += m[0];
    } else {
      open.push(m[0]);
      cur += m[0];
    }
  }
  cur += html.slice(last);
  out.push(cur);
  if (out.length > 1 && out[out.length - 1] === "") out.pop();
  return out;
}

function safeHref(href: string): string | null {
  return /^(https?:|mailto:|#)/i.test(href.trim()) ? href : null;
}

/** A link to another file next to the document (no scheme). */
function relativeHref(href: string): string | null {
  const h = href.trim();
  if (!h || /^[a-z][a-z0-9+.-]*:/i.test(h) || h.startsWith("//")) return null;
  return h;
}

/**
 * Markdown → HTML. Raw HTML in the source is shown escaped, links only keep
 * web/mailto targets, and images are emitted as `<img data-src>` without a
 * source when `allowImage(src)` (the caller loads local files as blobs),
 * otherwise as their alt text.
 */
export function renderMarkdown(src: string, allowImage: (src: string) => boolean, headings = new Map<string, number>()): string {
  const md = new Marked({ gfm: true, breaks: false });
  md.use({
    renderer: {
      heading({ depth, tokens }: Tokens.Heading) {
        const inner = this.parser.parseInline(tokens);
        const base = inner.replace(/<[^>]*>|&(?:#\d+|\w+);/g, "").toLowerCase()
          .replace(/[^\p{L}\p{M}\p{N}_\s-]/gu, "").trim().replace(/\s+/g, "-") || "section";
        let id = base;
        let suffix = headings.get(base) ?? 0;
        while (headings.has(id)) id = `${base}-${++suffix}`;
        headings.set(base, suffix);
        headings.set(id, 0);
        return `<h${depth} id="${id}">${inner}</h${depth}>\n`;
      },
      html({ text }: Tokens.HTML | Tokens.Tag) {
        return escapeHtml(text);
      },
      link(this: { parser: { parseInline(t: Tokens.Generic[]): string } }, tok: Tokens.Link) {
        const inner = this.parser.parseInline(tok.tokens);
        const title = tok.title ? ` title="${escapeHtml(tok.title)}"` : "";
        const href = safeHref(tok.href);
        if (href) return `<a href="${escapeHtml(href)}"${title} data-external>${inner}</a>`;
        const rel = relativeHref(tok.href);
        if (rel) return `<a href="#"${title} data-rel="${escapeHtml(rel)}">${inner}</a>`;
        return inner;
      },
      image(tok: Tokens.Image) {
        if (!allowImage(tok.href)) return `<span class="md-alt">${escapeHtml(tok.text || tok.href)}</span>`;
        return `<img alt="${escapeHtml(tok.text)}" data-src="${escapeHtml(tok.href)}">`;
      },
      code({ text, lang }: Tokens.Code) {
        const l = (lang || "").split(/\s/)[0];
        return `<pre><code class="hljs">${highlight(text, l || null)}</code></pre>`;
      },
    },
  });
  return md.parse(src, { async: false }) as string;
}

/** ANSI escape sequences (in notebook tracebacks). */
function stripAnsi(s: string): string {
  // eslint-disable-next-line no-control-regex
  return s.replace(/\x1b\[[0-9;]*[A-Za-z]/g, "");
}

const joinSrc = (v: unknown): string => (Array.isArray(v) ? v.join("") : typeof v === "string" ? v : "");

/**
 * Jupyter notebook → HTML: markdown cells rendered, code cells highlighted,
 * text / image outputs shown (HTML outputs and scripts are not).
 */
export function renderNotebook(json: string, allowImage: (src: string) => boolean): string {
  const nb = JSON.parse(json) as {
    cells?: { cell_type: string; source: unknown; execution_count?: number | null; outputs?: Record<string, unknown>[] }[];
    metadata?: { language_info?: { name?: string }; kernelspec?: { language?: string } };
  };
  const lang = nb.metadata?.language_info?.name ?? nb.metadata?.kernelspec?.language ?? "python";
  const headings = new Map<string, number>();
  let out = "";
  for (const cell of nb.cells ?? []) {
    const src = joinSrc(cell.source);
    if (cell.cell_type === "markdown") {
      out += `<div class="nb-md">${renderMarkdown(src, allowImage, headings)}</div>`;
    } else if (cell.cell_type === "code") {
      const n = cell.execution_count ?? " ";
      out += `<div class="nb-cell"><div class="nb-prompt">[${n}]</div><pre class="nb-code"><code class="hljs">${highlight(src, lang)}</code></pre></div>`;
      for (const o of cell.outputs ?? []) {
        const data = (o.data ?? {}) as Record<string, unknown>;
        let body = "";
        if (o.output_type === "stream") body = `<pre class="nb-text">${escapeHtml(joinSrc(o.text))}</pre>`;
        else if (o.output_type === "error")
          body = `<pre class="nb-text nb-err">${escapeHtml(stripAnsi(((o.traceback as string[]) ?? []).join("\n")))}</pre>`;
        else {
          const img = ["image/png", "image/jpeg", "image/gif"].find((t) => data[t]);
          if (img) body = `<img class="nb-img" loading="lazy" src="data:${img};base64,${escapeHtml(joinSrc(data[img]).replace(/\s/g, ""))}" alt="">`;
          else if (data["text/markdown"]) body = `<div class="nb-md">${renderMarkdown(joinSrc(data["text/markdown"]), allowImage, headings)}</div>`;
          else if (data["text/plain"]) body = `<pre class="nb-text">${escapeHtml(joinSrc(data["text/plain"]))}</pre>`;
        }
        if (body) out += `<div class="nb-out">${body}</div>`;
      }
    } else {
      out += `<pre class="nb-text">${escapeHtml(src)}</pre>`;
    }
  }
  return out;
}
