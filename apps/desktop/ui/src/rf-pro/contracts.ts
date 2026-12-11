import type { ComponentType, ReactNode } from 'react';

// RF-authored display contract. These props are projections from Rust, never RPC inputs.
export type SessionState = 'running' | 'waitingForApproval' | 'stopped' | 'error';
export type DisplayLifecycle = Readonly<{
  visible: boolean;
  active: boolean;
  reducedMotion: boolean;
}>;
export type LongMessageProps = Readonly<{
  text: string;
  // Public fallback hides approval/error content. The app's dedicated approval/error
  // UI must present those signals independently of this optional display component.
  kind: 'text' | 'approval' | 'error';
  lifecycle: DisplayLifecycle;
}>;
export type AgentNode = Readonly<{
  id: string;
  name?: string;
  state?: SessionState;
  children?: readonly AgentNode[];
}>;
export type AgentHierarchyProps = Readonly<{
  root?: AgentNode;
  lifecycle: DisplayLifecycle;
}>;
export type SkeletonProps = Readonly<{
  waitingForOutput: boolean;
  lifecycle: DisplayLifecycle;
}>;
export type PasteChipProps = Readonly<{
  text: string;
  // Keep the existing composer mounted: no interception of paste, IME, selection or undo.
  children: ReactNode;
  lifecycle: DisplayLifecycle;
}>;
export type LogTailProps = Readonly<{
  output?: string;
  viewer: 'terminal' | 'log-tail';
  lifecycle: DisplayLifecycle;
}>;
export type CompactionProps = Readonly<{
  item?: Readonly<{ id: string; type: 'contextCompaction' }>;
  lifecycle: DisplayLifecycle;
}>;
export type SessionBadgeProps = Readonly<{ state?: SessionState }>;

export type RfProComponents = Readonly<{
  LongMessageCollapse: ComponentType<LongMessageProps>;
  AgentHierarchy: ComponentType<AgentHierarchyProps>;
  SkeletonDataSet: ComponentType<SkeletonProps>;
  PasteChip: ComponentType<PasteChipProps>;
  LogTail: ComponentType<LogTailProps>;
  CompactionMarker: ComponentType<CompactionProps>;
  SessionStateBadge: ComponentType<SessionBadgeProps>;
}>;
