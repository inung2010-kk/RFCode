// Every visible RF string. Sources: [GPUI]/[SWIFT3]/[r8.3] reuse, [new] approved by ATLAS (PIXEL list),
// [ADR] fixed by the ADR.
export const S = {
  appTitle: "RF Code", // [GPUI]
  conversations: "Conversations", // [GPUI]
  newSession: "New session", // [GPUI]
  noFolderOpen: "No folder open", // [GPUI]
  keptOnThisMac: "Conversations are kept on this Mac only.", // [GPUI]
  openFolderTitle: "Open a folder to start.", // [GPUI]
  openFolderDescription: "Open a project folder to check the Codex CLI.", // [r8.3]
  providerName: "Codex CLI (ChatGPT)", // [GPUI]
  notConnected: "Not connected", // [new]
  checkingConnection: "Checking connection", // [SWIFT3]
  needsConsent: "Connected. Codex chat needs your consent below", // [SWIFT3]
  consented: "You consented. Codex chat is on.", // [SWIFT3]
  checkFailed: "Checking the Codex CLI sign-in failed: the connection failed.", // [SWIFT3]
  neverRunsLogin: "RF Code never runs codex login", // [GPUI]
  manageSignIn: "Manage this sign-in in the installed Codex CLI.", // [GPUI]
  checkConnection: "Check connection", // [GPUI]
  statusOnly: "Codex: status only, once per Check", // [SWIFT3]
  reviewConsent: "Review consent", // [GPUI]
  consentReason: "Codex needs your consent in Settings", // [SWIFT3]
  openSettings: "Open Settings", // [GPUI]
  waitingReason: "Waiting for your approval", // [GPUI]
  stopping: "Stopping…", // [GPUI]
  responseStopped: "Response stopped.", // [GPUI]
  codexReplied: "Codex replied.", // [new]
  approvalTitle: "Codex is waiting for your approval.", // [new]
  unknownItem: "Codex sent something RF Code cannot show", // [SWIFT3]
  outsideProject: "[outside project]", // [ADR §4.3]
  showChanges: "Show Changes Panel", // [new]
  hideChanges: "Hide Changes Panel", // [new]
  protectedContent: "Protected content · Review natively", // [ADR §4.3]
  ipcTimeout: "RF Code did not receive a response. The action may still be in progress.", // [ADR ui_ipc_timeout]
  attachRejected: "RF Code could not open this window. Quit RF Code and open it again. If this keeps happening, restart your Mac.", // [new] PIXEL final (BUG-G51-1 m3): attach refused at once, not a timeout
  notExecuted: "The action did not run.", // [new] ADR r2.3 L-1 state; pairs with ipcTimeout
  retrySendsOriginal: "Send retries the original message. You can edit it once RF Code knows the result.", // [new] GUARD H-1 (PIXEL)
  // Contract v3.1 channel states. [new] PIXEL review pending (SWIFT3 g5-1 v3).
  displayCatchingUp: "Updates are delayed. RF Code is catching up.", // [new] saturated (PIXEL)
  displayOutOfDate: "The display may be out of date.", // [new] automatic recovery spent (PIXEL)
  refreshDisplay: "Refresh display", // [new] one rf_ui_resync (PIXEL)
  recoverTitle: "This window stopped updating.", // [new] replaceRequired (PIXEL-reviewed)
  recoverHint: "Choose Recover Display from the View menu. Your conversations are not affected.", // [new] native View menu item "Recover Display", contract v3.1 M2 (PIXEL-reviewed)
} as const;

/** "Edit · N files changed +a −d"; counts appear only when Rust sent them. */
export function editSummary(files: number, added: bigint | null, removed: bigint | null): string {
  let text = `Edit · ${files} ${files === 1 ? "file" : "files"} changed`;
  if (added !== null) text += ` +${added}`;
  if (removed !== null) text += ` −${removed}`;
  return text;
}
