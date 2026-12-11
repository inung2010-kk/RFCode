// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import * as React from "react";
import { AnsiParser, type AnsiStyle } from "../lib/chatcn-ansi";
import { cn } from "../lib/utils";
import { CopyButton } from "./copy-button";
import { LiteralMatch } from "../lib/literal-match";
export interface AnsiOutputProps { text?: string | null; label?: string; query?: string }
function styleClass(style: AnsiStyle) {
  return cn(style.tone && "rf-ansi-" + style.tone, style.bold && "rf-bold",
    style.italic && "rf-italic", style.underline && "rf-underline", style.strike && "rf-strike");
}
export function AnsiOutput({ text, label = "Command output", query = "" }: AnsiOutputProps) {
  const parsed = React.useMemo(() => {
    const parser = new AnsiParser(); parser.push(text ?? "");
    return { lines: parser.lines, plain: parser.toPlainText() };
  }, [text]);
  if (text == null || text === "") return null;
  return <div data-slot="ansi-output" className="rf-output">
    <CopyButton value={parsed.plain} />
    <pre tabIndex={0} aria-label={label}>{query ? <LiteralMatch text={parsed.plain} query={query} /> : parsed.lines.map((line, i) =>
      <React.Fragment key={i}>{i ? "\n" : ""}{line.map((s, j) =>
        <span key={j} className={styleClass(s.style)}>{s.text}</span>)}</React.Fragment>)}</pre>
  </div>;
}

