// Typed commands with the contract v1 target and revision rules. No model field is ever sent.
import type { BridgeClient } from "./client";
import type { Preferences } from "./dto";

export const MAX_PROMPT_BYTES = 32768;
export const MAX_TITLE_CHARS = 120;

export function promptBytes(text: string): number {
  return new TextEncoder().encode(text).length;
}

export class Commands {
  constructor(private readonly client: BridgeClient) {}

  private get snapshot() { return this.client.getState().snapshot; }

  createConversation(): void {
    const s = this.snapshot;
    if (s) this.client.run("conversation.create", "rf_conversation_create", s.windowHandle, s.revision);
  }
  selectConversation(handle: string): void {
    const s = this.snapshot;
    if (s) this.client.run(`conversation.select.${handle}`, "rf_conversation_select", handle, s.revision);
  }
  /** False when nothing was sent, e.g. an unresolved rename with another title is frozen (GUARD H-1). */
  renameConversation(handle: string, title: string): boolean {
    const s = this.snapshot;
    const length = [...title].length;
    if (!s || length < 1 || length > MAX_TITLE_CHARS) return false;
    return this.client.run(`conversation.rename.${handle}`, "rf_conversation_rename", handle, s.revision, { title });
  }
  /** The title of an unresolved rename of `handle`: a retry resends exactly it. */
  frozenTitle(handle: string): string | null {
    const title = this.client.frozenAction(`conversation.rename.${handle}`)?.fields.title;
    return typeof title === "string" ? title : null;
  }
  deleteConversation(handle: string): void {
    const s = this.snapshot;
    if (s) this.client.run(`conversation.delete.${handle}`, "rf_conversation_delete", handle, s.revision);
  }
  chooseProject(): void {
    const s = this.snapshot;
    if (s) this.client.run("project.choose", "rf_project_choose", s.windowHandle, s.revision);
  }
  checkConnection(): void {
    const s = this.snapshot;
    if (s?.project) this.client.run("connection.check", "rf_connection_check", s.project.handle, s.revision);
  }
  disconnect(): void {
    const s = this.snapshot;
    if (s?.project) this.client.run("connection.disconnect", "rf_connection_disconnect", s.project.handle, s.revision);
  }
  /**
   * "Codex default": the request has only context and text. False when nothing was sent. Each
   * conversation has its own record (GUARD recheck M-1): while its prompt is unresolved, only the
   * same text is sent again there (GUARD H-1); other conversations stay free.
   */
  submitPrompt(text: string): boolean {
    const s = this.snapshot;
    const bytes = promptBytes(text);
    const handle = s?.activeConversationHandle;
    if (!s || !s.sendEnabled || !handle || bytes < 1 || bytes > MAX_PROMPT_BYTES) return false;
    return this.client.run(promptKey(handle), "rf_prompt_submit", handle, s.revision, { text });
  }
  /** The unresolved prompt of `handle`, frozen: its composer shows it read-only until resolved. */
  frozenPrompt(handle: string): string | null {
    const text = this.client.frozenAction(promptKey(handle))?.fields.text;
    return typeof text === "string" ? text : null;
  }
  stopTurn(): void {
    const s = this.snapshot;
    if (s?.turn) this.client.run("turn.stop", "rf_turn_stop", s.turn.handle, s.revision);
  }
  reviewConsent(): void {
    const s = this.snapshot;
    if (s?.consentHandle) this.client.run("consent.review", "rf_consent_review", s.consentHandle, s.revision);
  }
  reviewApproval(handle: string): void {
    const request = this.snapshot?.requests.find(r => r.handle === handle);
    if (request) this.client.run(`approval.review.${handle}`, "rf_approval_review", handle, request.revision);
  }
  dismissRequest(handle: string): void {
    const request = this.snapshot?.requests.find(r => r.handle === handle);
    if (request) this.client.run(`request.dismiss.${handle}`, "rf_request_dismiss", handle, request.revision);
  }
  updatePreferences(preferences: Preferences): void {
    const s = this.snapshot;
    if (s) this.client.run("preferences.update", "rf_preferences_update", s.windowHandle, s.revision, { preferences });
  }
}

/** The control key of a conversation's prompt (GUARD recheck M-1: one record per conversation). */
export function promptKey(handle: string): string {
  return `prompt.submit.${handle}`;
}
