// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface SendButtonProps {
  canSend: boolean;
  running?: boolean;
  onSend?: () => void;
  onStop?: () => void;
}
export function SendButton({ canSend, running = false, onSend, onStop }: SendButtonProps) {
  return <button type="button" data-slot="send-button" className="rf-button"
    disabled={running ? !onStop : !canSend || !onSend}
    onClick={running ? onStop : onSend}>{running ? "Stop" : "Send"}</button>;
}

