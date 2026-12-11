// Pure projections from Rust display DTOs to vendor props. Nothing is derived from raw text.
import type { DisplayFile, ItemStatus as VendorStatus } from "@/vendor/chatcn/lib/rf-contract";
import type { DisplayItem, DisplayText, FileChangeEntry, ItemStatus } from "@/bridge/dto";
import { S } from "@/strings";

export function textOf(value: DisplayText): string {
  return value.kind === "text" ? value.text : S.protectedContent;
}

/** The vendor has no "Declined" label yet, so a declined status is not shown (never shown as Failed). */
export function vendorStatus(status: ItemStatus): VendorStatus | null {
  return status === "declined" ? null : status;
}

export function exitCodeOf(value: string | null): number | null {
  if (value === null) return null;
  const n = Number(value);
  return Number.isSafeInteger(n) && String(n) === value ? n : null;
}

export function pathLabelOf(change: FileChangeEntry): string {
  const label = textOf(change.pathLabel);
  return change.outsideProject ? `${S.outsideProject} ${label}` : label;
}

export function displayFiles(items: readonly DisplayItem[]): DisplayFile[] {
  const files: DisplayFile[] = [];
  for (const item of items) {
    if (item.type !== "fileChange") continue;
    for (const change of item.changes) {
      const file: DisplayFile = { handle: change.handle, pathLabel: pathLabelOf(change) };
      if (change.diff) file.diff = textOf(change.diff);
      files.push(file);
    }
  }
  return files;
}

/** Sum only when every file sent a count; otherwise that side is hidden. */
export function changeTotals(changes: readonly FileChangeEntry[]): { added: bigint | null; removed: bigint | null } {
  const sum = (pick: (c: FileChangeEntry) => string | null) => {
    let total = 0n;
    for (const change of changes) {
      const value = pick(change);
      if (value === null) return null;
      total += BigInt(value);
    }
    return total;
  };
  return { added: sum(c => c.added), removed: sum(c => c.removed) };
}
