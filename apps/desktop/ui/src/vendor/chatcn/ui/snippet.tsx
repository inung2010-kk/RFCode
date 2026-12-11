// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import { CopyButton } from "./copy-button";
export interface SnippetProps { showLoginGuidance?: boolean }
export function Snippet({ showLoginGuidance = false }: SnippetProps) {
  return !showLoginGuidance ? null : <div data-slot="snippet" className="rf-code">
    <code>codex login</code><CopyButton value="codex login" />
  </div>;
}

