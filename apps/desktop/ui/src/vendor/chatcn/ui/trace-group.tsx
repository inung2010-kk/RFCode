// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayItem } from "../lib/rf-contract";
import { Trace } from "./trace";
export interface TraceGroupProps { items?: readonly DisplayItem[] | null; label?: string; contiguous?: boolean }
export function TraceGroup({ items, label, contiguous = false }: TraceGroupProps) {
  if (!items?.length) return null;
  const safe = contiguous && Boolean(label) && items.length >= 5 &&
    items.every(item => item.threadHandle === items[0]!.threadHandle &&
      !item.approval && !item.error && item.status !== "failed" && item.status !== "waiting" && item.status !== "declined");
  return safe ? <details data-slot="trace-group"><summary>{label}</summary><Trace items={items} /></details> :
    <Trace items={items} />;
}

