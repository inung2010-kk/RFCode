// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ReviewPreview } from "../lib/rf-contract";
export interface ConfirmationCardProps { preview?: ReviewPreview | null; onReview?: (handle: string) => void }
export function ConfirmationCard({ preview, onReview }: ConfirmationCardProps) {
  return !preview ? null : <section data-slot="confirmation-card" className="rf-review">
    <h3>{preview.title}</h3>
    {preview.offeredChoices?.length ? <><p>Codex offers:</p><ul>{preview.offeredChoices.map((choice, i) =>
      <li key={i}>{choice}</li>)}</ul></> : null}
    <button type="button" className="rf-button" disabled={!onReview}
      onClick={() => onReview?.(preview.handle)}>Review…</button>
  </section>;
}

