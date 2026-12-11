import * as React from "react";
import type { ControlStatus } from "@/bridge/client";
import { promptKey, type Commands } from "@/bridge/commands";
import type { DisplayItem, Message as MessageDto, RequestPreview, Snapshot } from "@/bridge/dto";
import { S, editSummary } from "@/strings";
import { ChangedFiles } from "@/vendor/chatcn/ui/changed-files";
import { ConfirmationCard } from "@/vendor/chatcn/ui/confirmation-card";
import { DiffViewer } from "@/vendor/chatcn/ui/diff-viewer";
import { EmptyState } from "@/vendor/chatcn/ui/empty-state";
import { Message } from "@/vendor/chatcn/ui/message";
import { PromptInput } from "@/vendor/chatcn/ui/prompt-input";
import { SystemNotice } from "@/vendor/chatcn/ui/system-notice";
import { ThinkingIndicator } from "@/vendor/chatcn/ui/thinking-indicator";
import { ToolBash } from "@/vendor/chatcn/ui/tool-bash";
import { ToolFallback } from "@/vendor/chatcn/ui/tool-fallback";
import { ToolMcp } from "@/vendor/chatcn/ui/tool-mcp";
import { changeTotals, displayFiles, exitCodeOf, textOf, vendorStatus } from "./display";

export type Controls = Readonly<Record<string, ControlStatus>>;

/**
 * The only two control results the UI states on its own: no answer (an IPC timeout, or an
 * unresolved result, GUARD H-1), or Rust evidence of no execution.
 */
export function ControlNote({ status }: { status: ControlStatus | undefined }) {
  if (status?.status === "timeout" || status?.status === "unknown") {
    return <p className="text-fg-muted" role="status">{S.ipcTimeout}</p>;
  }
  if (status?.status === "notExecuted") return <p className="text-fg-muted" role="status">{S.notExecuted}</p>;
  return null;
}

const button = "rf-button";

// S1 · connection card. Shown until Codex chat is on; the provider state is never guessed.
export function ConnectionCard({ snapshot, controls, commands }:
  { snapshot: Snapshot; controls: Controls; commands: Commands }) {
  const { connection, consentAccepted } = snapshot;
  if (connection === "ready" && consentAccepted) return null;
  const checking = connection === "checking" || controls["connection.check"]?.status === "pending";
  let status: string | null = null;
  if (connection === "notConnected" || connection === "locked") status = S.notConnected;
  else if (connection === "checking") status = S.checkingConnection;
  else if (connection === "ready") status = S.needsConsent;
  else if (connection === "error") status = S.checkFailed;
  const canCheck = snapshot.project !== null && connection !== "locked";
  return <section aria-label={S.providerName} className="mx-auto w-full max-w-[760px] rounded-[10px] border border-line bg-card p-4">
    <header className="flex items-center justify-between gap-3">
      <h2 className="font-semibold">{S.providerName}</h2>
      {status && <p>{status}</p>}
    </header>
    <p className="mt-3">{S.neverRunsLogin}</p>
    <p className="text-fg-muted">{S.manageSignIn}</p>
    <div className="mt-3 flex items-center justify-end gap-2">
      {connection === "ready" && snapshot.consentHandle && <button type="button" className={button}
        disabled={controls["consent.review"]?.status === "pending"}
        onClick={() => commands.reviewConsent()}>{S.reviewConsent}</button>}
      {canCheck && <button type="button" className={button} disabled={checking}
        onClick={() => commands.checkConnection()}>{checking ? S.checkingConnection : S.checkConnection}</button>}
    </div>
    <ControlNote status={controls["connection.check"]} />
    <ControlNote status={controls["consent.review"]} />
    <p className="mt-2 text-fg-subtle">{S.statusOnly}</p>
  </section>;
}

// S0/S2 · no folder.
export function NoFolder({ controls, commands }: { controls: Controls; commands: Commands }) {
  return <div className="grid flex-1 place-content-center">
    <EmptyState title={S.openFolderTitle} description={S.openFolderDescription}
      onOpenFolder={() => commands.chooseProject()} />
    <ControlNote status={controls["project.choose"]} />
    <p className="text-center text-fg-muted">{S.keptOnThisMac}</p>
  </div>;
}

export function MessageView({ message }: { message: MessageDto }) {
  const text = textOf(message.content);
  if (message.role === "notice") return <SystemNotice text={text} />;
  return <Message role={message.role} text={text} />;
}

// S6 preview only: the answer is given in the native review sheet.
export function ApprovalCard({ request, controls, commands }:
  { request: RequestPreview; controls: Controls; commands: Commands }) {
  const key = `approval.review.${request.handle}`;
  const locked = controls[key]?.status === "pending";
  return <div className="border-l-2 border-accent pl-2">
    <ConfirmationCard preview={{ handle: request.handle, title: S.approvalTitle }}
      onReview={locked ? undefined : handle => commands.reviewApproval(handle)} />
    <ControlNote status={controls[key]} />
  </div>;
}

// S4/S5 · one display item. Unknown kinds show one fixed line and no raw content.
export function ItemView({ item, onSelectFile }: { item: DisplayItem; onSelectFile: (handle: string) => void }) {
  switch (item.type) {
    case "commandExecution":
      return <ToolBash command={textOf(item.command)} output={item.output ? textOf(item.output) : null}
        status={vendorStatus(item.status)} exitCode={exitCodeOf(item.exitCode)} />;
    case "mcpToolCall":
      return <ToolMcp server={textOf(item.server)} tool={textOf(item.tool)} status={vendorStatus(item.status)}
        errorText={item.error ? textOf(item.error) : null} />;
    case "fileChange": {
      if (!item.changes.length) return null;
      const totals = changeTotals(item.changes);
      return <section className="rf-tool" aria-label="Edit">
        <p>{editSummary(item.changes.length, totals.added, totals.removed)}</p>
        <ChangedFiles files={displayFiles([item])} onSelectFile={onSelectFile} />
      </section>;
    }
    default:
      return <ToolFallback knownItem={true} />;
  }
}

export function ChangesPanel({ items, selected, onSelectFile }:
  { items: readonly DisplayItem[]; selected: string | null; onSelectFile: (handle: string) => void }) {
  const files = displayFiles(items);
  const file = files.find(f => f.handle === selected) ?? files[0];
  return <aside aria-label="Changes" className="flex w-[360px] shrink-0 flex-col gap-3 overflow-auto border-l border-line bg-surface p-3">
    <ChangedFiles files={files} onSelectFile={onSelectFile} />
    {file && <DiffViewer diff={file.diff ?? null} pathLabel={file.pathLabel} review={false} />}
  </aside>;
}

// Composer: typing stays enabled; only Send follows sendEnabled. No model picker ("Codex default").
// GUARD H-1: while this conversation's prompt is unresolved, the composer shows its original text
// read-only, and Send retries exactly it. Rust's evidence (accepted or notExecuted) frees it. Each
// conversation has its own record, so another conversation's prompt never locks this one (recheck M-1).
// GUARD m1-check L-2: each conversation has its own draft, so text never moves to another one.
export function Composer({ snapshot, controls, commands }:
  { snapshot: Snapshot; controls: Controls; commands: Commands }) {
  const [drafts, setDrafts] = React.useState<Readonly<Record<string, string>>>({});
  const running = snapshot.turn !== null;
  const handle = snapshot.activeConversationHandle;
  const draft = handle === null ? "" : drafts[handle] ?? "";
  const setDraft = (text: string) => {
    if (handle !== null) setDrafts(all => ({ ...all, [handle]: text }));
  };
  const submit = handle === null ? undefined : controls[promptKey(handle)];
  const pending = submit?.status === "pending";
  const frozen = handle === null ? null : commands.frozenPrompt(handle);
  const prevControls = React.useRef(controls);
  React.useEffect(() => {
    // Clear a conversation's draft only after Rust accepted its prompt, wherever the user is now.
    const before = prevControls.current;
    prevControls.current = controls;
    const accepted = Object.keys(drafts).filter(h =>
      controls[promptKey(h)]?.status === "accepted" && before[promptKey(h)]?.status !== "accepted");
    if (accepted.length === 0) return;
    setDrafts(all => {
      const next = { ...all };
      for (const h of accepted) delete next[h];
      return next;
    });
  }, [controls, drafts]);
  let reason: string | undefined;
  let consentButton = false;
  if (snapshot.badge === "waitingForYourApproval") reason = S.waitingReason;
  else if (!snapshot.sendEnabled && snapshot.connection === "ready" && !snapshot.consentAccepted) {
    reason = S.consentReason;
    consentButton = snapshot.consentHandle !== null;
  }
  return <div className="mx-auto w-full max-w-[760px] px-6 pb-4">
    {consentButton && <div className="flex justify-end">
      <button type="button" className={button} onClick={() => commands.reviewConsent()}>{S.openSettings}</button>
    </div>}
    <PromptInput value={frozen ?? draft} onValueChange={frozen !== null ? keepFrozen : setDraft}
      canSend={snapshot.sendEnabled && !pending}
      running={running} disabledReason={reason}
      onSend={text => { commands.submitPrompt(text); }}
      onStop={running ? () => commands.stopTurn() : undefined} />
    {snapshot.turn?.stopping && <p className="text-fg-muted" role="status">{S.stopping}</p>}
    <ControlNote status={submit} />
    {frozen !== null && !pending && <p className="text-fg-muted" role="status">{S.retrySendsOriginal}</p>}
    <p className="mt-2 text-center text-fg-subtle">{S.keptOnThisMac}</p>
  </div>;
}

/** A frozen prompt ignores edits: the shown text is always the one a retry sends. */
function keepFrozen(): void {}

export function TurnStatus({ snapshot, visible }: { snapshot: Snapshot; visible: boolean }) {
  return <>
    <ThinkingIndicator active={snapshot.badge === "running"} visible={visible} />
    {snapshot.badge === "stopped" && <SystemNotice text={S.responseStopped} />}
  </>;
}
