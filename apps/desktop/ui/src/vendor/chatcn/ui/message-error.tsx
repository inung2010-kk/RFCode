// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface MessageErrorProps { text?: string | null }
export function MessageError({ text }: MessageErrorProps) {
  return text == null || text === "" ? null : <section data-slot="message-error" role="alert" className="rf-error">
    <h3>Codex reported an error</h3><p className="rf-preserve">{text}</p>
  </section>;
}

