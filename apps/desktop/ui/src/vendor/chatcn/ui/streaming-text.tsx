// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export function StreamingText({ text }: { text?: string | null }) {
  return text == null || text === "" ? null : <span data-slot="streaming-text" className="rf-preserve">{text}</span>;
}

