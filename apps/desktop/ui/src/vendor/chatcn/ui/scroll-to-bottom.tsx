// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface ScrollToBottomProps { detached?: boolean; onJump: () => void }
export function ScrollToBottom({ detached = false, onJump }: ScrollToBottomProps) {
  return detached ? <button type="button" data-slot="scroll-to-bottom"
    className="rf-button" onClick={onJump}>Jump to latest</button> : null;
}

