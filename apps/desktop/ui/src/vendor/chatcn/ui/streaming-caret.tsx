// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { MotionProps } from "../lib/rf-contract";
import { useRendererActivity } from "../hooks/use-renderer-activity";
export function StreamingCaret(props: MotionProps) {
  const animate = useRendererActivity(props);
  if (!props.active) return null;
  return <span aria-hidden="true" data-slot="streaming-caret" data-motion={animate ? "running" : "stopped"}
    className="rf-caret">▍</span>;
}

