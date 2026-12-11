// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayLink, LinkProps } from "../lib/rf-contract";
export interface SourcesProps extends LinkProps { links?: readonly DisplayLink[] | null }
export function Sources({ links, onOpenLink }: SourcesProps) {
  if (!links?.length) return null;
  return <ul data-slot="sources" className="rf-sources">
    {links.map(link => <li key={link.handle}>
      {link.label && <span>{link.label} </span>}
      <button type="button" className="rf-link" disabled={!onOpenLink}
        onClick={() => onOpenLink?.(link.handle)}>{link.host}</button>
      <span aria-hidden="true" className="rf-image-placeholder" />
    </li>)}
  </ul>;
}

