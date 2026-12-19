import { useHostEnv } from "@sealpilot/plugin-client";
import { useState, type ReactNode } from "react";
import "./ai.css";

/** A Markdown subset for AI answers (headings, lists, tables, code blocks, quotes, rules, bold, italics, inline
 * code, paragraphs), rendered as React elements: model output is never inserted as HTML. `caret`: the text is
 * still arriving (a blinking caret follows it). */
export function Markdown({ text, caret }: { text: string; caret?: boolean }) {
  return <div className={caret ? "md streaming" : "md"}>{blocks(text)}</div>;
}

const LIST = /^(\s*)([-*•+]|\d+[.)])\s+/;
const FENCE = /^\s*(```|~~~)/;
const TABLE = /^\s*\|.*\|?\s*$/;
const RULE = /^\s*([-*_])(\s*\1){2,}\s*$/;
const NUM = /^[−+-]?[$¥€]?\s?[\d,.]+\s?(%|[kKmM]|USD|USDT|x|×|笔|次|天|h|m)?$/;

function blocks(text: string): ReactNode[] {
  const out: ReactNode[] = [];
  const lines = text.replace(/\r\n/g, "\n").split("\n");
  let i = 0;
  let key = 0;
  while (i < lines.length) {
    const line = lines[i];
    if (line.trim() === "") {
      i++;
      continue;
    }
    const fence = FENCE.exec(line);
    if (fence) {
      const lang = line.trim().slice(3).trim();
      const body: string[] = [];
      i++;
      while (i < lines.length && !lines[i].trim().startsWith(fence[1])) body.push(lines[i++]);
      i++;
      out.push(<CodeBlock key={key++} lang={lang} code={body.join("\n")} />);
      continue;
    }
    const h = /^(#{1,6})\s+(.*)$/.exec(line);
    if (h) {
      const level = Math.min(h[1].length, 4);
      const Tag = level <= 2 ? "h3" : level === 3 ? "h4" : "h5";
      out.push(
        <Tag key={key++} className={`md-h md-h${level}`}>
          {inline(h[2].replace(/\s#+\s*$/, ""))}
        </Tag>,
      );
      i++;
      continue;
    }
    if (RULE.test(line)) {
      out.push(<hr key={key++} className="md-hr" />);
      i++;
      continue;
    }
    if (/^\s*>/.test(line)) {
      const body: string[] = [];
      while (i < lines.length && /^\s*>/.test(lines[i])) body.push(lines[i++].replace(/^\s*>\s?/, ""));
      out.push(
        <blockquote key={key++} className="md-quote">
          {blocks(body.join("\n"))}
        </blockquote>,
      );
      continue;
    }
    if (LIST.test(line)) {
      const ordered = /^\s*\d+[.)]\s+/.test(line);
      const start = ordered ? parseInt(line.trim(), 10) : undefined;
      const items: ReactNode[] = [];
      while (i < lines.length && LIST.test(lines[i])) {
        const m = LIST.exec(lines[i])!;
        const depth = Math.min(3, Math.floor(m[1].replace(/\t/g, "  ").length / 2));
        let body = lines[i].slice(m[0].length);
        i++;
        // A wrapped continuation line belongs to the item.
        while (i < lines.length && /^\s{2,}\S/.test(lines[i]) && !LIST.test(lines[i])) body += " " + lines[i++].trim();
        items.push(
          <li key={items.length} className={depth ? `md-d${depth}` : undefined}>
            {inline(body)}
          </li>,
        );
      }
      out.push(
        ordered ? (
          <ol key={key++} start={start && start !== 1 ? start : undefined}>
            {items}
          </ol>
        ) : (
          <ul key={key++}>{items}</ul>
        ),
      );
      continue;
    }
    if (TABLE.test(line) && line.includes("|", line.indexOf("|") + 1)) {
      const rows: string[][] = [];
      let align: ("l" | "r" | "c")[] = [];
      while (i < lines.length && TABLE.test(lines[i])) {
        const cells = lines[i].trim().replace(/^\|/, "").replace(/\|$/, "").split("|").map((c) => c.trim());
        if (cells.every((c) => /^:?-{2,}:?$/.test(c))) align = cells.map((c) => (c.startsWith(":") && c.endsWith(":") ? "c" : c.endsWith(":") ? "r" : "l"));
        else rows.push(cells);
        i++;
      }
      out.push(<Table key={key++} rows={rows} align={align} />);
      continue;
    }
    const para: string[] = [];
    while (i < lines.length && lines[i].trim() !== "" && !/^(#{1,6}\s|\s*>|\s*```|\s*~~~)/.test(lines[i]) && !LIST.test(lines[i]) && !(TABLE.test(lines[i]) && lines[i].trim().startsWith("|")) && !RULE.test(lines[i]))
      para.push(lines[i++]);
    if (para.length === 0) para.push(lines[i++]);
    out.push(<p key={key++}>{para.map((p, j) => [j > 0 ? <br key={`b${j}`} /> : null, ...inline(p)])}</p>);
  }
  return out;
}

/** A table that scrolls sideways on its own on a narrow screen; figures line up on the right. */
function Table({ rows, align }: { rows: string[][]; align: ("l" | "r" | "c")[] }) {
  const [head, ...body] = rows;
  if (!head) return null;
  const cls = (ci: number, c: string) => {
    const a = align[ci] ?? (NUM.test(c.replace(/\*/g, "")) ? "r" : "l");
    return a === "r" ? "num" : a === "c" ? "mid" : undefined;
  };
  return (
    <div className="md-table-wrap" tabIndex={0} role="region" aria-label={head.join(" / ")}>
      <table className="md-table">
        <thead>
          <tr>
            {head.map((c, ci) => (
              <th key={ci} className={cls(ci, body[0]?.[ci] ?? "")}>
                {inline(c)}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {body.map((r, ri) => (
            <tr key={ri}>
              {head.map((_, ci) => (
                <td key={ci} className={cls(ci, r[ci] ?? "")}>
                  {inline(r[ci] ?? "")}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

function CodeBlock({ lang, code }: { lang: string; code: string }) {
  const { lang: ui } = useHostEnv();
  const [done, setDone] = useState(false);
  const zh = ui === "zh";
  return (
    <div className="md-code-wrap">
      <div className="md-code-bar">
        <span>{lang}</span>
        <button
          type="button"
          className="md-code-copy"
          onClick={() =>
            navigator.clipboard?.writeText(code).then(() => {
              setDone(true);
              setTimeout(() => setDone(false), 1500);
            })
          }
        >
          {done ? (zh ? "已复制" : "Copied") : zh ? "复制" : "Copy"}
        </button>
      </div>
      <pre className="md-code" tabIndex={0}>
        <code>{code}</code>
      </pre>
    </div>
  );
}

function inline(s: string): ReactNode[] {
  const out: ReactNode[] = [];
  const re = /(\*\*[^*]+\*\*|__[^_]+__|`[^`]+`|~~[^~]+~~|\*[^*\s][^*]*\*|(?<![\w])_[^_\s][^_]*_(?![\w]))/g;
  let last = 0;
  let m: RegExpExecArray | null;
  let k = 0;
  while ((m = re.exec(s))) {
    if (m.index > last) out.push(s.slice(last, m.index));
    const tok = m[0];
    if (tok.startsWith("**") || tok.startsWith("__")) out.push(<strong key={k++}>{inline(tok.slice(2, -2))}</strong>);
    else if (tok.startsWith("`")) out.push(<code key={k++}>{tok.slice(1, -1)}</code>);
    else if (tok.startsWith("~~")) out.push(<del key={k++}>{tok.slice(2, -2)}</del>);
    else out.push(<em key={k++}>{tok.slice(1, -1)}</em>);
    last = m.index + tok.length;
  }
  if (last < s.length) out.push(s.slice(last));
  return out;
}
