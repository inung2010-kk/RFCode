// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import { statusLabels, type ItemStatus } from "../lib/rf-contract";
export interface RunStatusProps { status?: ItemStatus | null }
export function RunStatus({ status }: RunStatusProps) {
  if (!status || !Object.hasOwn(statusLabels, status)) return null;
  return <span data-slot="run-status" role="status" className="rf-status">{statusLabels[status]}</span>;
}

