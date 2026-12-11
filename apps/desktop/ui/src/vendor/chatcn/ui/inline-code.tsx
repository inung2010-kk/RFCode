// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export function InlineCode({ text }: { text?: string | null }) {
  return text == null || text === "" ? null : <code data-slot="inline-code">{text}</code>;
}

