/** Find-in-page for the file viewer: matches over an element's text, painted
 *  with the CSS Custom Highlight API where available. */

export const MAX_FIND_MATCHES = 5000;

interface TextSpan {
  node: Text;
  start: number;
}

/** Ranges of `query` in `root`'s text (smart case: case-sensitive if it has capitals). */
export function findRanges(root: HTMLElement, query: string): Range[] {
  if (!query) return [];
  const spans: TextSpan[] = [];
  let text = "";
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT, {
    acceptNode: (n) => ((n.parentElement?.closest(".n, .no-find") ? NodeFilter.FILTER_REJECT : NodeFilter.FILTER_ACCEPT)),
  });
  for (let n = walker.nextNode(); n; n = walker.nextNode()) {
    spans.push({ node: n as Text, start: text.length });
    text += (n as Text).data;
  }
  const sensitive = query !== query.toLowerCase();
  const hay = sensitive ? text : text.toLowerCase();
  const needle = sensitive ? query : query.toLowerCase();
  const ranges: Range[] = [];
  let si = 0;
  const locate = (pos: number): [Text, number] => {
    while (si < spans.length - 1 && spans[si + 1].start <= pos) si++;
    return [spans[si].node, pos - spans[si].start];
  };
  for (let i = hay.indexOf(needle); i >= 0 && ranges.length < MAX_FIND_MATCHES; i = hay.indexOf(needle, i + needle.length)) {
    const r = document.createRange();
    const [sn, so] = locate(i);
    r.setStart(sn, so);
    const save = si;
    const [en, eo] = locate(i + needle.length);
    // An end exactly at a node boundary belongs to the previous node.
    if (eo === 0 && si > save) r.setEnd(spans[si - 1].node, spans[si - 1].node.data.length);
    else r.setEnd(en, eo);
    si = save;
    ranges.push(r);
  }
  return ranges;
}

type HighlightRegistry = Map<string, unknown>;
const registry = (): HighlightRegistry | null => (globalThis.CSS as unknown as { highlights?: HighlightRegistry })?.highlights ?? null;
const HighlightCtor = (globalThis as unknown as { Highlight?: new (...r: Range[]) => unknown }).Highlight;

export function paintMatches(ranges: Range[], current: number) {
  const reg = registry();
  if (!reg || !HighlightCtor) return;
  reg.set("sshy-find", new HighlightCtor(...ranges.slice(0, 2000)));
  if (ranges[current]) reg.set("sshy-find-current", new HighlightCtor(ranges[current]));
  else reg.delete("sshy-find-current");
}

export function clearMatches() {
  const reg = registry();
  reg?.delete("sshy-find");
  reg?.delete("sshy-find-current");
}

export function scrollToRange(r: Range) {
  const el = r.startContainer.parentElement;
  el?.scrollIntoView({ block: "center", inline: "nearest" });
}
