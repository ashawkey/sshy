/** Small CSV / TSV parser for table previews (RFC 4180 quoting). */

export interface Table {
  rows: string[][];
  /** Stopped at `maxRows`. */
  truncated: boolean;
}

export function parseCsv(text: string, delim = ",", maxRows = 1000): Table {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let quoted = false;
  let i = 0;
  let rowStart = 0;
  const n = text.length;
  const endRow = () => {
    row.push(field);
    field = "";
    rows.push(row);
    row = [];
  };
  while (i < n) {
    const c = text[i];
    if (quoted) {
      if (c === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i += 2;
          continue;
        }
        quoted = false;
      } else {
        field += c;
      }
      i++;
      continue;
    }
    if (c === '"' && field === "") {
      quoted = true;
    } else if (c === delim) {
      row.push(field);
      field = "";
    } else if (c === "\n" || c === "\r") {
      if (c === "\r" && text[i + 1] === "\n") i++;
      endRow();
      rowStart = i + 1;
      if (rows.length >= maxRows) return { rows, truncated: i + 1 < n };
    } else {
      field += c;
    }
    i++;
  }
  if (rowStart < n) endRow();
  return { rows, truncated: false };
}
