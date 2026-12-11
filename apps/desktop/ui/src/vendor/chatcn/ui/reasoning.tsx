// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface ReasoningProps { summary?: readonly string[] | null }
export function Reasoning({ summary }: ReasoningProps) {
  if (!summary?.some(part => part !== "")) return null;
  return <details data-slot="reasoning" className="rf-reasoning">
    <summary>Reasoning</summary>{summary.map((part, i) => <p key={i} className="rf-preserve">{part}</p>)}
  </details>;
}

