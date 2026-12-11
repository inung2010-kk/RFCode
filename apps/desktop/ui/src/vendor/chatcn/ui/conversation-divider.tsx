// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface ConversationDividerProps { timestampLabel?: string | null; turnBoundary?: boolean }
export function ConversationDivider({ timestampLabel, turnBoundary = false }: ConversationDividerProps) {
  if (!timestampLabel && !turnBoundary) return null;
  return <div role="separator" data-slot="conversation-divider">{timestampLabel}</div>;
}

