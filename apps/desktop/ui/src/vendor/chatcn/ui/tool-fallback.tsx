// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ItemStatus } from "../lib/rf-contract";
import { ToolCall } from "./tool-call";
export interface ToolFallbackProps { knownItem: boolean; label?: string | null; status?: ItemStatus | null; text?: string | null }
export function ToolFallback({ knownItem, label, status, text }: ToolFallbackProps) {
  return !knownItem ? null : <ToolCall
    title={label || "Codex sent something RF Code cannot show"} status={status} text={text} />;
}

