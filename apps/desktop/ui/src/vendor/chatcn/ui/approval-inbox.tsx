// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { ReviewPreview } from "../lib/rf-contract";
import { ConfirmationCard } from "./confirmation-card";
export interface ApprovalInboxProps { requests?: readonly ReviewPreview[] | null; onReview?: (handle: string) => void }
export function ApprovalInbox({ requests, onReview }: ApprovalInboxProps) {
  return !requests?.length ? null : <div data-slot="approval-inbox">
    {requests.map(request => <ConfirmationCard key={request.handle} preview={request} onReview={onReview} />)}
  </div>;
}

