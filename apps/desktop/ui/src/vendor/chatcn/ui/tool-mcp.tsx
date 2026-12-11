// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayJson, ItemStatus } from "../lib/rf-contract";
import { ToolCall } from "./tool-call";
import { JsonViewer } from "./json-viewer";
export interface ToolMcpProps {
  server?: string | null; tool?: string | null; status?: ItemStatus | null;
  arguments?: DisplayJson; result?: DisplayJson; errorText?: string | null;
}
export function ToolMcp({ server, tool, status, arguments: args, result, errorText }: ToolMcpProps) {
  if (!server || !tool) return null;
  return <ToolCall title={"MCP · " + server + " · " + tool} status={status}>
    <JsonViewer value={args} label="Arguments" />
    {result != null && <JsonViewer value={result} label="Result" />}
    {errorText && <p role="alert" className="rf-preserve">{errorText}</p>}
  </ToolCall>;
}

