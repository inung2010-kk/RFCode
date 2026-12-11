// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface PlanStep { handle: string; text: string; status?: string | null }
export interface PlanProps { steps?: readonly PlanStep[] | null }
export function Plan({ steps }: PlanProps) {
  return !steps?.length ? null : <ol data-slot="plan">{steps.map(step => <li key={step.handle}>
    {step.text}{step.status && <span> · {step.status}</span>}</li>)}</ol>;
}

