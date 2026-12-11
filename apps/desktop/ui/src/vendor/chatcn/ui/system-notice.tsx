// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface SystemNoticeProps { text?: string | null }
export function SystemNotice({ text }: SystemNoticeProps) {
  return text == null || text === "" ? null : <p data-slot="system-notice" role="status">{text}</p>;
}

