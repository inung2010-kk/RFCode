// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface AgentNotificationItem {
  handle: string; conversationHandle: string; label: string; pending: boolean;
}
export interface AgentNotificationProps {
  items?: readonly AgentNotificationItem[] | null;
  onNavigate?: (conversationHandle: string) => void;
  onDismiss?: (handle: string) => void;
}
export function AgentNotification({ items, onNavigate, onDismiss }: AgentNotificationProps) {
  if (!items?.length) return null;
  return <ul data-slot="agent-notification">{items.map(item => <li key={item.handle}>
    <span>{item.label}</span>
    {item.pending && <span>Waiting for your approval</span>}
    <button type="button" className="rf-button" disabled={!onNavigate}
      onClick={() => onNavigate?.(item.conversationHandle)}>Review…</button>
    {onDismiss && <button type="button" className="rf-button" aria-label={"Dismiss " + item.label}
      onClick={() => onDismiss(item.handle)}>Dismiss</button>}
  </li>)}</ul>;
}

