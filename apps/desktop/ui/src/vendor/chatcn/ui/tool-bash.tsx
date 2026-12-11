// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ItemStatus } from "../lib/rf-contract";
import { ToolCall } from "./tool-call";
import { AnsiOutput } from "./ansi-output";
export interface ToolBashProps { command?: string | null; output?: string | null; status?: ItemStatus | null; exitCode?: number | null }
export function ToolBash({ command, output, status, exitCode }: ToolBashProps) {
  if (!command && !output) return null;
  return <ToolCall title="Shell" status={status}>
    {command && <pre>{command}</pre>}
    <AnsiOutput text={output} />
    {exitCode != null && <p>exit {exitCode}</p>}
  </ToolCall>;
}

