// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayJson } from "../lib/rf-contract";
import * as React from "react";
import { CopyButton } from "./copy-button";
import { LiteralMatch } from "../lib/literal-match";
export interface JsonViewerProps { value?: DisplayJson; label?: string }
export function JsonViewer({ value, label = "JSON" }: JsonViewerProps) {
  const [query, setQuery] = React.useState("");
  if (value === undefined) return null;
  const text = JSON.stringify(value, null, 2);
  return <details data-slot="json-viewer" className="rf-json">
    <summary>{label}</summary><CopyButton value={text} />
    <input type="search" aria-label="Search keys and values" maxLength={256}
      value={query} onChange={event => setQuery(event.currentTarget.value.slice(0, 256))} />
    <pre tabIndex={0}><LiteralMatch text={text} query={query} /></pre>
  </details>;
}

