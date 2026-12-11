// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ItemStatus } from "../lib/rf-contract";
import { ToolCall } from "./tool-call";
import { CodeBlock } from "./code-block";
export interface ToolFileReadProps {
  /** Set only after Rust has verified commandActions[type=read] projection. */
  source?: "commandActions.read";
  pathLabel?: string | null;
  code?: string | null;
  status?: ItemStatus | null;
}
export function ToolFileRead({ source, pathLabel, code, status }: ToolFileReadProps) {
  if (source !== "commandActions.read" || !pathLabel) return null;
  return <ToolCall title={"Read · " + pathLabel} status={status}>
    <CodeBlock code={code} />
  </ToolCall>;
}

