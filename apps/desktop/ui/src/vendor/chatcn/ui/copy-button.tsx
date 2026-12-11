// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import * as React from "react";
export interface CopyButtonProps {
  value?: string | null;
  label?: string;
  onCopy?: (text: string) => void | Promise<void>;
}
/** Copy is an explicit gesture over Rust-safe text. No feedback expiry timer. */
export function CopyButton({ value, label = "Copy", onCopy }: CopyButtonProps) {
  const [feedback, setFeedback] = React.useState<"copied" | "failed" | null>(null);
  const mounted = React.useRef(true);
  const request = React.useRef(0);
  React.useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; request.current++; };
  }, []);
  React.useEffect(() => { request.current++; setFeedback(null); }, [value]);
  const copy = async () => {
    if (value == null || value === "") return;
    const current = ++request.current;
    try {
      if (onCopy) await onCopy(value);
      else if (navigator.clipboard?.writeText) await navigator.clipboard.writeText(value);
      else return;
      if (mounted.current && request.current === current) setFeedback("copied");
    } catch {
      if (mounted.current && request.current === current) setFeedback("failed");
    }
  };
  return <button type="button" data-slot="copy-button" className="rf-button"
    disabled={value == null || value === ""} onClick={() => { void copy(); }}>
    {feedback === "copied" ? "Copied" : feedback === "failed" ? "Copy failed" : label}
  </button>;
}

