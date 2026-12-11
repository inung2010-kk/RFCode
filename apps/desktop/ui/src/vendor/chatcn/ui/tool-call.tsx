// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ReactNode } from "react";
import type { ItemStatus } from "../lib/rf-contract";
import { RunStatus } from "./run-status";
export interface ToolCallProps {
  title?: string | null;
  status?: ItemStatus | null;
  text?: string | null;
  children?: ReactNode;
}
export function ToolCall({ title, status, text, children }: ToolCallProps) {
  if (!title && !text && children == null) return null;
  return <section data-slot="tool-call" className="rf-tool">
    <header>{title}<RunStatus status={status} /></header>
    {text != null && <p className="rf-preserve">{text}</p>}{children}
  </section>;
}

