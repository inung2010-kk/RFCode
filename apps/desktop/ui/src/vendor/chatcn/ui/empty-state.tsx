// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface EmptyStateProps { title?: string; description?: string; onOpenFolder?: () => void }
export function EmptyState({ title, description, onOpenFolder }: EmptyStateProps) {
  if (!title && !description && !onOpenFolder) return null;
  return <section data-slot="empty-state" className="rf-empty">
    {title && <h2>{title}</h2>}{description && <p>{description}</p>}
    {onOpenFolder && <button type="button" className="rf-button" onClick={onOpenFolder}>Open Folder…</button>}
  </section>;
}

