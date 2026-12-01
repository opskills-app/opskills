import type { ReactNode } from "react";
import type { HighlightColor, ViewKind } from "../api";
import { cx } from "./ui";

/** How each highlight color looks in the output box, which is dark in both themes. */
export const MARK_CLASS: Record<HighlightColor, string> = {
  amber: "bg-amber-400/25 text-amber-200",
  red: "bg-rose-500/30 text-rose-200",
  green: "bg-emerald-500/25 text-emerald-200",
  blue: "bg-sky-500/25 text-sky-200",
  purple: "bg-violet-500/35 text-violet-200",
};

/** A line's text with its highlights, and with each occurrence of the search text `q`
 *  (lower case) marked on top of them. */
export function MarkedText({ text, marks, q }: { text: string; marks?: [number, number, HighlightColor][]; q: string }) {
  if (!text) return <> </>;
  const found: [number, number][] = [];
  if (q) {
    const lower = text.toLowerCase();
    for (let i = lower.indexOf(q); i !== -1; i = lower.indexOf(q, i + q.length)) found.push([i, i + q.length]);
  }
  if (!found.length && !marks?.length) return <>{text}</>;
  // Every place the look changes, then one piece between each two of them.
  const cuts = new Set<number>([0, text.length]);
  for (const [s, e] of marks ?? []) cuts.add(Math.min(s, text.length)).add(Math.min(e, text.length));
  for (const [s, e] of found) cuts.add(s).add(e);
  const at = [...cuts].sort((a, b) => a - b);
  const parts: ReactNode[] = [];
  for (let k = 0; k + 1 < at.length; k++) {
    const [s, e] = [at[k], at[k + 1]];
    const piece = text.slice(s, e);
    const searched = found.some(([a, b]) => s >= a && e <= b);
    const mark = (marks ?? []).find(([a, b]) => s >= a && e <= b);
    if (searched) parts.push(<mark key={s} className="rounded-sm bg-amber-300/80 text-black">{piece}</mark>);
    else if (mark) parts.push(<span key={s} data-mark={mark[2]} className={cx("rounded-sm px-0.5", MARK_CLASS[mark[2]] ?? MARK_CLASS.amber)}>{piece}</span>);
    else parts.push(piece);
  }
  return <>{parts}</>;
}

/** A block larger than this is shown as text. */
export const MAX_VIEW_LINES = 2000;
const MAX_VIEW_CHARS = 256 * 1024;

/** Rows of a CSV text: quoted fields can hold commas, quotes ("") and line breaks. */
export function parseCsv(text: string): string[][] | null {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let quoted = false;
  let wasQuoted = false;
  const endField = () => {
    row.push(field);
    field = "";
    wasQuoted = false;
  };
  const endRow = () => {
    endField();
    if (row.length > 1 || row[0] !== "") rows.push(row);
    row = [];
  };
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (quoted) {
      if (c === '"' && text[i + 1] === '"') {
        field += '"';
        i++;
      } else if (c === '"') quoted = false;
      else field += c;
    } else if (c === '"' && field === "" && !wasQuoted) {
      quoted = true;
      wasQuoted = true;
    } else if (c === ",") endField();
    else if (c === "\n") endRow();
    else if (c !== "\r") field += c;
  }
  if (quoted) return null;
  if (field !== "" || row.length) endRow();
  return rows.length ? rows : null;
}

/** A value in a table cell: text as it is, anything nested as compact JSON. */
function cell(v: unknown): string {
  if (v === null || v === undefined) return "";
  return typeof v === "object" ? JSON.stringify(v) : String(v);
}

function Table({ head, rows }: { head?: string[]; rows: string[][] }) {
  return (
    <div className="scroll-thin overflow-x-auto">
      <table className="w-max min-w-[240px] border-collapse text-left text-[12.5px] leading-5">
        {head && (
          <thead>
            <tr>
              {head.map((h, i) => (
                <th key={i} className="border-b border-white/15 px-3 py-1.5 font-medium text-white/60">
                  {h}
                </th>
              ))}
            </tr>
          </thead>
        )}
        <tbody>
          {rows.map((r, i) => (
            <tr key={i} className="border-b border-white/[0.06] last:border-0">
              {r.map((c, j) => (
                <td key={j} className={cx("max-w-[480px] px-3 py-1 align-top break-words whitespace-pre-wrap", !head && j === 0 && "text-white/60")}>
                  {c}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

const isRecord = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

function JsonView({ value }: { value: unknown }) {
  if (Array.isArray(value) && value.length > 0 && value.every(isRecord)) {
    const head: string[] = [];
    for (const item of value) for (const k of Object.keys(item)) if (!head.includes(k)) head.push(k);
    return <Table head={head} rows={value.map((item) => head.map((k) => cell(item[k])))} />;
  }
  if (isRecord(value) && Object.keys(value).length > 0) return <Table rows={Object.entries(value).map(([k, v]) => [k, cell(v)])} />;
  return <pre className="scroll-thin overflow-x-auto px-3 py-2 whitespace-pre">{JSON.stringify(value, null, 2)}</pre>;
}

/** Inline Markdown: code, bold, italic and links to http(s) addresses. Never HTML. */
function inline(text: string, key = "i"): ReactNode[] {
  const out: ReactNode[] = [];
  const re = /`([^`]+)`|\*\*([^*]+)\*\*|__([^_]+)__|\*([^*\s][^*]*)\*|\b_([^_\s][^_]*)_\b|\[([^\]]+)\]\((https?:\/\/[^\s)]+)\)/g;
  let at = 0;
  for (let m = re.exec(text); m; m = re.exec(text)) {
    if (m.index > at) out.push(text.slice(at, m.index));
    const k = `${key}-${m.index}`;
    if (m[1] !== undefined) out.push(<code key={k} className="rounded bg-white/10 px-1 font-mono text-[12px]">{m[1]}</code>);
    else if (m[2] !== undefined || m[3] !== undefined) out.push(<strong key={k} className="font-semibold text-white">{inline(m[2] ?? m[3], k)}</strong>);
    else if (m[4] !== undefined || m[5] !== undefined) out.push(<em key={k}>{inline(m[4] ?? m[5], k)}</em>);
    else
      out.push(
        <a key={k} href={m[7]} target="_blank" rel="noopener noreferrer" className="text-sky-300 underline decoration-sky-300/40 hover:decoration-sky-300">
          {m[6]}
        </a>,
      );
    at = m.index + m[0].length;
  }
  if (at < text.length) out.push(text.slice(at));
  return out;
}

const tableRow = (line: string) =>
  line
    .trim()
    .replace(/^\||\|$/g, "")
    .split("|")
    .map((c) => c.trim());

/** Markdown drawn as elements: headings, lists, quotes, code, tables, rules, paragraphs. */
function MarkdownView({ text }: { text: string }) {
  const lines = text.split("\n");
  const out: ReactNode[] = [];
  let i = 0;
  const item = /^\s*(?:[-*+]|\d+[.)])\s+(.*)$/;
  while (i < lines.length) {
    const line = lines[i];
    const key = `b${i}`;
    if (!line.trim()) {
      i++;
    } else if (/^\s*```/.test(line)) {
      const code: string[] = [];
      for (i++; i < lines.length && !/^\s*```/.test(lines[i]); i++) code.push(lines[i]);
      i++;
      out.push(<pre key={key} className="scroll-thin my-2 overflow-x-auto rounded-md bg-black/30 px-3 py-2 font-mono text-[12px] leading-5 whitespace-pre">{code.join("\n")}</pre>);
    } else if (/^#{1,6}\s/.test(line)) {
      const level = line.match(/^#+/)![0].length;
      const size = level === 1 ? "text-base" : level === 2 ? "text-[15px]" : "text-sm";
      out.push(<p key={key} role="heading" aria-level={level} className={cx("mt-3 mb-1 font-semibold text-white first:mt-0", size)}>{inline(line.replace(/^#+\s+/, "").replace(/\s+#+\s*$/, ""), key)}</p>);
      i++;
    } else if (/^\s*([-*_])(\s*\1){2,}\s*$/.test(line)) {
      out.push(<hr key={key} className="my-3 border-white/15" />);
      i++;
    } else if (line.includes("|") && i + 1 < lines.length && /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/.test(lines[i + 1])) {
      const head = tableRow(line);
      const rows: string[][] = [];
      for (i += 2; i < lines.length && lines[i].includes("|") && lines[i].trim(); i++) rows.push(tableRow(lines[i]));
      out.push(
        <div key={key} className="my-2">
          <Table head={head} rows={rows} />
        </div>,
      );
    } else if (item.test(line)) {
      const ordered = /^\s*\d/.test(line);
      const items: string[] = [];
      for (; i < lines.length && item.test(lines[i]) && /^\s*\d/.test(lines[i]) === ordered; i++) items.push(lines[i].match(item)![1]);
      const List = ordered ? "ol" : "ul";
      out.push(
        <List key={key} className={cx("my-1.5 space-y-0.5 pl-5", ordered ? "list-decimal" : "list-disc")}>
          {items.map((t, k) => (
            <li key={k}>{inline(t, `${key}-${k}`)}</li>
          ))}
        </List>,
      );
    } else if (/^\s*>/.test(line)) {
      const quote: string[] = [];
      for (; i < lines.length && /^\s*>/.test(lines[i]); i++) quote.push(lines[i].replace(/^\s*>\s?/, ""));
      out.push(<blockquote key={key} className="my-2 border-l-2 border-white/25 pl-3 text-white/70">{inline(quote.join(" "), key)}</blockquote>);
    } else {
      const para: string[] = [];
      for (; i < lines.length && lines[i].trim() && !/^\s*(```|#{1,6}\s|>)/.test(lines[i]) && !item.test(lines[i]); i++) para.push(lines[i].trim());
      out.push(<p key={key} className="my-1.5">{inline(para.join(" "), key)}</p>);
    }
  }
  return <div className="px-3 py-2 font-sans text-[13px] leading-6 text-white/85">{out}</div>;
}

/** What a block's text is drawn as, or why it can't be. */
export function renderView(kind: ViewKind, lines: string[]): { node: ReactNode; what: string } | { problem: string } {
  const text = lines.join("\n");
  if (lines.length > MAX_VIEW_LINES || text.length > MAX_VIEW_CHARS) return { problem: "It is too large to draw, so it is shown as text." };
  if (kind === "json") {
    try {
      const value: unknown = JSON.parse(text);
      const what = Array.isArray(value) ? `${value.length} ${value.length === 1 ? "item" : "items"}` : "JSON";
      return { node: <JsonView value={value} />, what };
    } catch {
      return { problem: "This isn't JSON, so it is shown as text." };
    }
  }
  if (kind === "csv") {
    const rows = parseCsv(text);
    if (!rows) return { problem: "This isn't CSV (a quote is left open), so it is shown as text." };
    const [head, ...rest] = rows;
    return { node: <Table head={head} rows={rest} />, what: `${rest.length} ${rest.length === 1 ? "row" : "rows"}` };
  }
  if (kind === "keyvalue") {
    const rows: string[][] = [];
    for (const l of lines) {
      if (!l.trim() || l.trimStart().startsWith("#")) continue;
      const eq = l.indexOf("=");
      if (eq < 1) return { problem: "A line here isn't key=value, so it is shown as text." };
      rows.push([l.slice(0, eq).trim(), l.slice(eq + 1).trim()]);
    }
    if (!rows.length) return { problem: "There is nothing to draw." };
    return { node: <Table rows={rows} />, what: `${rows.length} ${rows.length === 1 ? "value" : "values"}` };
  }
  return { node: <MarkdownView text={text} />, what: "Markdown" };
}
