// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ItemStatus } from "../lib/rf-contract";
import { ToolCall } from "./tool-call";
import { CodeBlock } from "./code-block";
export interface ToolFileWriteProps { pathLabel?: string | null; text?: string | null; status?: ItemStatus | null }
export function ToolFileWrite({ pathLabel, text, status }: ToolFileWriteProps) {
  return !pathLabel ? null : <ToolCall title={"Write · " + pathLabel} status={status}>
    <CodeBlock code={text} />
  </ToolCall>;
}

