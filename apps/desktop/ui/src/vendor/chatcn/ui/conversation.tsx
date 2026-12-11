// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import * as React from "react";
export interface ConversationProps {
  children?: React.ReactNode;
  /** Changes only when a Rust page/event has been applied. */
  revision?: string | number;
  visible?: boolean;
}
export function Conversation({ children, revision, visible = true }: ConversationProps) {
  const viewport = React.useRef<HTMLDivElement>(null);
  const following = React.useRef(true);
  React.useLayoutEffect(() => {
    const node = viewport.current;
    if (visible && following.current && node) node.scrollTop = node.scrollHeight;
  }, [revision, visible]);
  return <div ref={viewport} role="log" aria-live="off" aria-label="Conversation"
    tabIndex={0} data-slot="conversation" className="rf-conversation"
    onScroll={event => {
      const n = event.currentTarget;
      following.current = n.scrollHeight - n.scrollTop - n.clientHeight <= 8;
    }}>{children}</div>;
}
export function ConversationContent({ children }: { children?: React.ReactNode }) {
  return <div data-slot="conversation-content" className="rf-conversation-content">{children}</div>;
}

