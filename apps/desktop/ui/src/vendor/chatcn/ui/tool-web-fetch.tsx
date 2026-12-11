// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayLink, ItemStatus, LinkProps } from "../lib/rf-contract";
import { Sources } from "./sources";
import { ToolCall } from "./tool-call";
export interface ToolWebFetchProps extends LinkProps {
  action?: "openPage" | "search" | "findInPage" | "other" | null;
  link?: DisplayLink | null; status?: ItemStatus | null;
}
export function ToolWebFetch({ action, link, status, onOpenLink }: ToolWebFetchProps) {
  return action !== "openPage" || !link ? null : <ToolCall title="openPage" status={status}>
    <Sources links={[link]} onOpenLink={onOpenLink} />
  </ToolCall>;
}

