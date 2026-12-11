// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayLink, LinkProps } from "../lib/rf-contract";
import { Sources } from "./sources";
export interface ModelStatusProps extends LinkProps { label?: string | null; links?: readonly DisplayLink[] | null }
export function ModelStatus({ label, links, onOpenLink }: ModelStatusProps) {
  return !label ? null : <div data-slot="model-status"><span>{label}</span>
    <Sources links={links} onOpenLink={onOpenLink} /></div>;
}

