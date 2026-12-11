// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { MotionProps } from "../lib/rf-contract";
import { useRendererActivity } from "../hooks/use-renderer-activity";
export interface ThinkingIndicatorProps extends MotionProps {}
export function ThinkingIndicator(props: ThinkingIndicatorProps) {
  const animate = useRendererActivity(props);
  if (!props.active) return null;
  return <span role="status" data-slot="thinking-indicator" data-motion={animate ? "running" : "stopped"}>
    <span aria-hidden="true" className="rf-spinner">●</span> Responding…
  </span>;
}

