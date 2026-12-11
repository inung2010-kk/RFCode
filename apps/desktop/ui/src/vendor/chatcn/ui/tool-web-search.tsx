// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayLink, ItemStatus, LinkProps } from "../lib/rf-contract";
import { Sources } from "./sources";
import { ToolCall } from "./tool-call";
export interface ToolWebSearchProps extends LinkProps {
  query?: string | null; status?: ItemStatus | null; links?: readonly DisplayLink[] | null;
}
export function ToolWebSearch({ query, status, links, onOpenLink }: ToolWebSearchProps) {
  if (query == null || query === "") return null;
  return <ToolCall title="Web search" text={query} status={status}>
    <Sources links={links} onOpenLink={onOpenLink} />
  </ToolCall>;
}

