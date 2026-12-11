// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ReactNode } from "react";
export interface MessageProps {
  role: "user" | "assistant" | "system";
  text?: string | null;
  children?: ReactNode;
}
export function Message({ role, text, children }: MessageProps) {
  if ((text == null || text === "") && children == null) return null;
  return <article data-slot="message" className="rf-message" aria-label={role === "user" ? "You" : role === "assistant" ? "Codex" : "System"}>
    <header>{role === "user" ? "You" : role === "assistant" ? "Codex" : "System"}</header>
    <div data-slot="message-content" className="rf-preserve">{children ?? text}</div>
  </article>;
}
/** URL avatars are deliberately not accepted. */
export function MessageAvatar({ label }: { label: string }) {
  return <span data-slot="message-avatar" role="img" aria-label={label} className="rf-image-placeholder" />;
}
export function MessageContent({ children }: { children?: ReactNode }) {
  return <div data-slot="message-content">{children}</div>;
}

