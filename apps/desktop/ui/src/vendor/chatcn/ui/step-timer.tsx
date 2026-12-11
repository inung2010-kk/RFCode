// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface StepTimerProps { durationLabel?: string | null }
export function StepTimer({ durationLabel }: StepTimerProps) {
  return !durationLabel ? null : <span data-slot="step-timer">{durationLabel}</span>;
}

