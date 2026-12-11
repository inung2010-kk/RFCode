// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import * as React from "react";
import type { DisplayLink, LinkProps } from "../lib/rf-contract";
import { CodeBlock } from "./code-block";

export interface MarkdownProps extends LinkProps {
  children?: string;
  text?: string | null;
  /** Rust supplies handles keyed by the exact displayed link text. No URL prop. */
  links?: Readonly<Record<string, DisplayLink>>;
}
/**
 * RF closed renderer replacing Streamdown's raw-HTML pipeline.
 * No HTML AST/raw plugin exists: every leaf is React-escaped text.
 * Supported blocks: paragraphs, headings, lists, tables and fenced code.
 * Unsupported math/mermaid/image syntax stays text, images get placeholders.
 */
function inline(text: string, links: MarkdownProps["links"], open: LinkProps["onOpenLink"]): React.ReactNode[] {
  // A bounded display parser must not repeatedly rescan a hostile sequence of open brackets.
  if (text.length > 4096 || (text.match(/\[/g)?.length ?? 0) > 64) return [text];
  const pieces = text.split(/(!?\[[^\]\n]*\]\([^\n)]*\)|\x60[^\x60\n]+\x60|\*\*[^*\n]+\*\*)/g);
  return pieces.map((part, i) => {
    const image = /^!\[([^\]]*)\]\([\s\S]*\)$/.exec(part);
    if (image) return <span key={i} role="img" aria-label={image[1] || "Image"}
      className="rf-image-placeholder">[Image]</span>;
    const link = /^\[([^\]]*)\]\([\s\S]*\)$/.exec(part);
    if (link) {
      const display = links && Object.hasOwn(links, link[1]!) ? links[link[1]!] : undefined;
      return display ? <button key={i} type="button" className="rf-link" disabled={!open}
        onClick={() => open?.(display.handle)}>{link[1]} ({display.host})</button> :
        <span key={i}>{link[1]}</span>;
    }
    if (part.startsWith("`") && part.endsWith("`")) return <code key={i}>{part.slice(1, -1)}</code>;
    if (part.startsWith("**") && part.endsWith("**")) return <strong key={i}>{part.slice(2, -2)}</strong>;
    return part;
  });
}
function cells(line: string) {
  return line.replace(/^\s*\|/, "").replace(/\|\s*$/, "").split("|").map(c => c.trim());
}
export function Markdown({ children, text, links, onOpenLink }: MarkdownProps) {
  const source = text ?? children;
  if (source == null || source === "") return null;
  if (source.length > 32768) return <div data-slot="markdown" className="rf-markdown">
    <p>Formatting stops here: the rest of this long answer is shown as plain text.</p>
    <pre className="rf-preserve">{source}</pre>
  </div>;
  const lines = source.split("\n"), blocks: React.ReactNode[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i]!;
    const fence = /^\s*(`{3,}|~{3,})([\w-]*)\s*$/.exec(line);
    if (fence) {
      const body: string[] = [];
      const closes = (candidateLine: string) => {
        const candidate = candidateLine.replace(/^[ \t]*/, "");
        const run = candidate.match(fence[1]![0] === "`" ? /^`+/ : /^~+/)?.[0] ?? "";
        // A CR before the split LF is a line ending, not code after the marker.
        return run.length >= fence[1]!.length && /^[ \t]*\r?$/.test(candidate.slice(run.length));
      };
      i++;
      while (i < lines.length && !closes(lines[i]!)) body.push(lines[i++]!);
      if (i < lines.length) i++;
      blocks.push(<CodeBlock key={blocks.length} code={body.join("\n")} language={fence[2]} />);
      continue;
    }
    if (i + 1 < lines.length && line.includes("|") &&
      /^\s*\|?\s*:?-{3,}:?\s*(\|\s*:?-{3,}:?\s*)+\|?\s*$/.test(lines[i + 1]!)) {
      const head = cells(line), rows: string[][] = [];
      i += 2;
      while (i < lines.length && lines[i]!.includes("|") && lines[i]!.trim()) rows.push(cells(lines[i++]!));
      blocks.push(<table key={blocks.length}><thead><tr>{head.map((c, j) =>
        <th key={j}>{inline(c, links, onOpenLink)}</th>)}</tr></thead><tbody>
        {rows.map((r, j) => <tr key={j}>{head.map((_, k) =>
          <td key={k}>{inline(r[k] ?? "", links, onOpenLink)}</td>)}</tr>)}
      </tbody></table>);
      continue;
    }
    if (!line.trim()) { i++; continue; }
    const heading = /^(#{1,6})\s+(.+)$/.exec(line);
    if (heading) {
      blocks.push(React.createElement("h" + heading[1]!.length, { key: blocks.length },
        inline(heading[2]!, links, onOpenLink)));
      i++; continue;
    }
    if (/^\s*[-*+]\s+/.test(line)) {
      const items: string[] = [];
      while (i < lines.length && /^\s*[-*+]\s+/.test(lines[i]!))
        items.push(lines[i++]!.replace(/^\s*[-*+]\s+/, ""));
      blocks.push(<ul key={blocks.length}>{items.map((s, j) => <li key={j}>{inline(s, links, onOpenLink)}</li>)}</ul>);
      continue;
    }
    const paragraph: string[] = [line]; i++;
    while (i < lines.length && lines[i]!.trim() && !/^\s*(`{3,}|~{3,}|#{1,6}\s|[-*+]\s)/.test(lines[i]!))
      paragraph.push(lines[i++]!);
    blocks.push(<p key={blocks.length} className="rf-preserve">{inline(paragraph.join("\n"), links, onOpenLink)}</p>);
  }
  return <div data-slot="markdown" className="rf-markdown">{blocks}</div>;
}

