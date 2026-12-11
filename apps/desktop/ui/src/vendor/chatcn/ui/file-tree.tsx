// Adapted for RF Code from chatcn Free; upstream and patch hashes: ../source-manifest.json.
// Application-only, read-only RF display subset; see adjacent NOTICE.md.
import type { DisplayFile } from "../lib/rf-contract";
import { ChangedFiles, type ChangedFilesProps } from "./changed-files";
export interface FileTreeProps extends ChangedFilesProps {}
interface Branch { name: string; files: DisplayFile[]; children: Map<string, Branch> }
export function FileTree({ files, onSelectFile }: FileTreeProps) {
  if (!files?.length) return null;
  if (files.length < 6 || files.some(file => file.pathLabel.startsWith("[outside project]") ||
    file.pathLabel.startsWith("/") || file.pathLabel.split("/").length > 32 ||
    file.pathLabel.split("/").includes("..")))
    return <ChangedFiles files={files} onSelectFile={onSelectFile} />;
  const root: Branch = { name: "", files: [], children: new Map() };
  for (const file of files) {
    const parts = file.pathLabel.split("/");
    let branch = root;
    for (const name of parts.slice(0, -1)) {
      if (!branch.children.has(name)) branch.children.set(name, { name, files: [], children: new Map() });
      branch = branch.children.get(name)!;
    }
    branch.files.push(file);
  }
  function render(branch: Branch): import("react").ReactNode {
    return <ul>{[...branch.children].map(([name, child]) => <li key={name}><details open>
      <summary>{name}/</summary>{render(child)}</details></li>)}
      {branch.files.map(file => <li key={file.handle}>{onSelectFile ?
        <button type="button" className="rf-link" onClick={() => onSelectFile(file.handle)}>{file.pathLabel}</button> :
        file.pathLabel}</li>)}</ul>;
  }
  return <div data-slot="file-tree">{render(root)}</div>;
}

