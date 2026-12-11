// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayJson } from "../lib/rf-contract";
import { CopyButton } from "./copy-button";
export interface JsonViewerProps { value?: DisplayJson; label?: string }
export function JsonViewer({ value, label = "JSON" }: JsonViewerProps) {
  if (value === undefined) return null;
  const text = JSON.stringify(value, null, 2);
  return <details data-slot="json-viewer" className="rf-json">
    <summary>{label}</summary><CopyButton value={text} />
    <pre tabIndex={0}>{text}</pre>
  </details>;
}

