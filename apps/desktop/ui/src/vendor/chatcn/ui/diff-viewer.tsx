// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
export interface DiffViewerProps { diff?: string | null; pathLabel?: string; review?: false }
export function DiffViewer({ diff, pathLabel }: DiffViewerProps) {
  if (diff == null || diff === "") return null;
  return <section data-slot="diff-viewer" data-review="false" className="rf-diff">
    {pathLabel && <h3>{pathLabel}</h3>}
    <pre tabIndex={0} aria-label="Changes">{diff.split("\n").map((line, i) =>
      <span key={i} className={line.startsWith("+") ? "rf-diff-added" : line.startsWith("-") ?
        "rf-diff-removed" : undefined}>{i ? "\n" : ""}{line}</span>)}</pre>
  </section>;
}

