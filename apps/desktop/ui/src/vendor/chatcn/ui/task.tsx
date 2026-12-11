// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ItemStatus } from "../lib/rf-contract";
import { RunStatus } from "./run-status";
export interface TaskProps { childHandle?: string | null; label?: string | null; status?: ItemStatus | null; message?: string | null }
export function Task({ childHandle, label, status, message }: TaskProps) {
  if (!childHandle) return null;
  return <div data-slot="task">{label}<RunStatus status={status} />{message && <p>{message}</p>}</div>;
}

