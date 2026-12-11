import type {
  AgentHierarchyProps, CompactionProps, LongMessageProps, LogTailProps,
  PasteChipProps, SessionBadgeProps, SkeletonProps,
} from './contracts';
import './stub.css';

// RF-authored public fallbacks. No private vendor implementation or acquisition access.
export function LongMessageCollapse({ text, kind }: LongMessageProps) {
  if (kind !== 'text') return null;
  return <div className="rf-message-text">{text}</div>;
}
export function PasteChip({ children }: PasteChipProps) { return <>{children}</>; }
export function AgentHierarchy(_props: AgentHierarchyProps) { return null; }
export function SkeletonDataSet(_props: SkeletonProps) { return null; }
export function LogTail(_props: LogTailProps) { return null; }
export function CompactionMarker(_props: CompactionProps) { return null; }
export function SessionStateBadge(_props: SessionBadgeProps) { return null; }
