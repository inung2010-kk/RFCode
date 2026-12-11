// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayFile } from "../lib/rf-contract";
export interface ChangedFilesProps { files?: readonly DisplayFile[] | null; onSelectFile?: (handle: string) => void }
export function ChangedFiles({ files, onSelectFile }: ChangedFilesProps) {
  return !files?.length ? null : <ul data-slot="changed-files" className="rf-files">
    {files.map(file => <li key={file.handle}>
      {onSelectFile ? <button type="button" className="rf-link"
        onClick={() => onSelectFile(file.handle)}>{file.pathLabel}</button> : file.pathLabel}
    </li>)}
  </ul>;
}

