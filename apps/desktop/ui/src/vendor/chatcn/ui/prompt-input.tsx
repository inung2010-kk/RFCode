// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import * as React from "react";
import { SendButton } from "./send-button";
export interface PromptInputProps {
  value: string;
  onValueChange: (text: string) => void;
  onSend: (text: string) => void;
  onStop?: () => void;
  canSend: boolean;
  running?: boolean;
  disabledReason?: string;
}
export function PromptInput({ value, onValueChange, onSend, onStop, canSend,
  running = false, disabledReason }: PromptInputProps) {
  const composing = React.useRef(false);
  const compositionEnter = React.useRef(false);
  const send = () => {
    if (canSend && !running && !composing.current && value.trim()) onSend(value);
  };
  return <div data-slot="prompt-input" className="rf-prompt"
    onDragOver={event => event.preventDefault()} onDrop={event => event.preventDefault()}>
    {disabledReason && <p>{disabledReason}</p>}
    <textarea aria-label="Message RF Code" value={value}
      onChange={event => onValueChange(event.currentTarget.value)}
      onCompositionStart={() => { composing.current = true; compositionEnter.current = false; }}
      onCompositionEnd={() => { composing.current = false; }}
      onBlur={() => { composing.current = false; compositionEnter.current = false; }}
      onKeyUp={event => { if (event.key === "Enter") compositionEnter.current = false; }}
      onKeyDown={event => {
        if (event.key !== "Enter") { compositionEnter.current = false; return; }
        // Track the actual commit key, including end-before-keydown with native 229.
        // A mouse/space/arrow commit must not consume the next deliberate Enter.
        if (composing.current || event.nativeEvent.isComposing || event.nativeEvent.keyCode === 229) {
          compositionEnter.current = true;
          return;
        }
        if (compositionEnter.current || event.shiftKey || event.altKey || event.ctrlKey || event.metaKey) return;
        event.preventDefault();
        if (!event.repeat) send();
      }}
      onPaste={event => {
        if (event.clipboardData.files.length && !event.clipboardData.getData("text/plain")) event.preventDefault();
      }} />
    <SendButton canSend={canSend && Boolean(value.trim())} running={running}
      onSend={send} onStop={onStop} />
  </div>;
}

