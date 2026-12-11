// RF display inputs, not Codex wire types. Rust owns projection, permissions and state.
export interface MotionProps {
  /** Actual live work, supplied by Rust state. Defaults to false. */
  active?: boolean;
  /** Native main-window visibility/activity, supplied by the RF screen. */
  visible?: boolean;
  reducedMotion?: boolean;
}
export interface DisplayLink {
  handle: string;
  /** Full host from the Rust link broker, never stripped or shortened. */
  host: string;
  label?: string;
}
export interface LinkProps {
  onOpenLink?: (handle: string) => void;
}
export type DisplayJson = null | boolean | number | string | readonly DisplayJson[] |
  { readonly [key: string]: DisplayJson };
export type ItemStatus = "running" | "completed" | "failed" | "stopped" | "waiting" | "declined";
export const statusLabels: Record<ItemStatus, string> = {
  running: "Running", completed: "Done", failed: "Failed",
  stopped: "Stopped", waiting: "Waiting for your approval", declined: "Declined",
};
export interface DisplayItem {
  handle: string;
  threadHandle: string;
  /** Already projected label. Never derive it from a command or output. */
  label?: string;
  status: ItemStatus;
  approval?: boolean;
  error?: boolean;
}
export interface DisplayFile {
  handle: string;
  /** Project-relative or Rust-projected protected label. Never an OS file path. */
  pathLabel: string;
  diff?: string;
}
export interface ReviewPreview {
  handle: string;
  title: string;
  offeredChoices?: readonly string[];
}
export const protectedContent = "Protected content · Review natively";

