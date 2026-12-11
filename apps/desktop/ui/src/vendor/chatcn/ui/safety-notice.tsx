// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayLink, LinkProps } from "../lib/rf-contract";
import { Sources } from "./sources";
export interface SafetyNoticeProps extends LinkProps { text?: string | null; links?: readonly DisplayLink[] | null }
export function SafetyNotice({ text, links, onOpenLink }: SafetyNoticeProps) {
  return !text ? null : <section data-slot="safety-notice" role="status">
    <p>{text}</p><Sources links={links} onOpenLink={onOpenLink} />
  </section>;
}

