// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import { languageLabel } from "../lib/chatcn-highlighter";
import { CopyButton } from "./copy-button";
export interface CodeBlockProps {
  code?: string | null;
  language?: string;
  label?: string;
}
export function CodeBlock({ code, language, label }: CodeBlockProps) {
  if (code == null || code === "") return null;
  return <div data-slot="code-block" className="rf-code">
    <div className="rf-toolbar">{label ?? languageLabel(language)}<CopyButton value={code} label="Copy code" /></div>
    <pre tabIndex={0}><code>{code}</code></pre>
  </div>;
}

