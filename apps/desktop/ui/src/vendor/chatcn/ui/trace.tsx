// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayItem } from "../lib/rf-contract";
import { RunStatus } from "./run-status";
export interface TraceProps { items?: readonly DisplayItem[] | null }
export function Trace({ items }: TraceProps) {
  if (!items?.length) return null;
  return <ol data-slot="trace">{items.map(item => <li key={item.handle}>
    {item.label}<RunStatus status={item.status} />
  </li>)}</ol>;
}

