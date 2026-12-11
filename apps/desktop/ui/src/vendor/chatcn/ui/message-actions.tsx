// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import { CopyButton } from "./copy-button";
export interface MessageActionsProps { text?: string | null }
export function MessageActions({ text }: MessageActionsProps) {
  return text == null || text === "" ? null : <div data-slot="message-actions"><CopyButton value={text} /></div>;
}

