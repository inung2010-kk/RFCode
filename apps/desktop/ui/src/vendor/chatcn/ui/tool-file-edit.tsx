// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayFile, ItemStatus } from "../lib/rf-contract";
import { ChangedFiles } from "./changed-files";
import { ToolCall } from "./tool-call";
export interface ToolFileEditProps { files?: readonly DisplayFile[] | null; status?: ItemStatus | null; onSelectFile?: (handle: string) => void }
export function ToolFileEdit({ files, status, onSelectFile }: ToolFileEditProps) {
  return !files?.length ? null : <ToolCall title="Edit" status={status}>
    <ChangedFiles files={files} onSelectFile={onSelectFile} />
  </ToolCall>;
}

