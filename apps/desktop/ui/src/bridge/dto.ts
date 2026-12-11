// UI <-> Tauri Rust bridge types (FORGE G5-1 UI contract v3.1 4dced2c3…, with v3.2 bf0c6f2b… M1/L1).
// Decoders are strict: unknown fields, wrong types or non-canonical decimals are rejected.
import { isDecimal } from "./decimal";

export const UI_PROTOCOL_VERSION = 1;

export type RejectCode =
  | "invalidRequest" | "staleView" | "staleTarget" | "busy" | "rateLimited" | "capacity" | "unavailable";
export type OperationKind =
  | "projectChoose" | "consentReview" | "approvalReview" | "connectionCheck"
  | "connectionDisconnect" | "turnStop" | "conversationSave" | "linkOpen";
export type Outcome = "completed" | "cancelled" | "failed" | "stale";
export type FailureCode =
  | "nativeUnavailable" | "presentationFailed" | "stateRejected" | "persistenceFailed"
  | "cleanupFailed" | "transportUnavailable" | "operationFailed";

export type DisplayText = { kind: "text"; text: string } | { kind: "protected" };
export type ConnectionState = "notConnected" | "checking" | "ready" | "error" | "locked";
export type Badge = "running" | "waitingForYourApproval" | "stopped" | "error";

export interface Project { handle: string; label: DisplayText; branch: DisplayText | null }
export interface Conversation { handle: string; title: DisplayText; updatedMs: string }
export interface Message { handle: string; role: "user" | "assistant" | "notice"; content: DisplayText }
export interface Turn { handle: string; stopping: boolean }
export interface RequestPreview {
  handle: string; revision: string; protected: true; questionCount: string | number; answerWindowSeconds: 60;
}
export interface Settled {
  opId: string; kind: OperationKind; outcome: Outcome; failureCode: FailureCode | null; ackToken: string;
}
export interface OperationView {
  opId: string; kind: OperationKind; phase: "queued" | "presented" | "settled";
  clientActionIds: string[]; terminal: Settled | null;
}
export interface RejectedAction { clientActionId: string; notExecuted: true }
export interface Preferences { theme: "dark" | "light" | "system"; fontScale: number; wrap: boolean }

// S4/S5 display items. Not yet in contract v1: SWIFT3 proposal, accepted only when present.
export type ItemStatus = "running" | "completed" | "failed" | "declined";
export interface FileChangeEntry {
  handle: string; pathLabel: DisplayText; outsideProject: boolean;
  added: string | null; removed: string | null; diff: DisplayText | null;
}
export type DisplayItem =
  | { type: "commandExecution"; handle: string; command: DisplayText; status: ItemStatus; exitCode: string | null; output: DisplayText | null }
  | { type: "fileChange"; handle: string; status: ItemStatus; changes: FileChangeEntry[] }
  | { type: "mcpToolCall"; handle: string; server: DisplayText; tool: DisplayText; status: ItemStatus; error: DisplayText | null }
  | { type: "unknown"; handle: string };

export interface Snapshot {
  revision: string;
  windowHandle: string;
  replayNamespace: string;
  nextActionNumber: string;
  project: Project | null;
  connection: ConnectionState;
  activeConversationHandle: string | null;
  conversations: Conversation[];
  messages: Message[];
  turn: Turn | null;
  badge: Badge | null;
  requests: RequestPreview[];
  consentHandle: string | null;
  consentAccepted: boolean;
  sendEnabled: boolean;
  operations: OperationView[];
  rejectedActions: RejectedAction[];
  preferences: Preferences;
  items?: DisplayItem[];
}

export type UiEvent =
  | { type: "snapshot"; snapshot: Snapshot }
  | ({ type: "operationSettled" } & Settled)
  | { type: "domain"; name: DomainEventName };

export const DOMAIN_EVENTS = [
  "conversationChanged", "messageDelta", "itemChanged", "approvalOpened", "approvalClosed",
  "consentChanged", "connectionChanged", "stallNotice", "turnEnded", "displayError", "resyncRequired",
] as const;
export type DomainEventName = (typeof DOMAIN_EVENTS)[number];

export type ChannelState = "ok" | "saturated" | "replaceRequired";
export type MarkerState = "reserved" | "sendAttempted" | "recoveryNeeded";

/** Contract v3.1 line 38: attachGeneration equals viewEpoch and seq equals sequence (checked). */
export interface Envelope {
  uiProtocolVersion: 1; viewEpoch: string; attachGeneration: string; connectionGeneration: string;
  sequence: string; seq: string; channelState: ChannelState; event: UiEvent;
}

/**
 * A channel message: the Envelope plus its consumption proof (contract v3.1 line 98). The token
 * lives only here and in the receipt sender; it never enters view state, the DOM, logs or errors.
 */
export interface ChannelMessage { envelope: Envelope; receiptToken: string }

/** Reply of rf_ui_attach and rf_ui_resync (contract v3.1 line 117). It never carries a token. */
export interface ControlReply {
  channelState: ChannelState; markerState: MarkerState; envelope: Envelope | null;
  code: RejectCode | null; retryAfterMs: string | null;
}

/** rf_channel_ack reply (contract v3.2 L1): the only two closed shapes. */
export type ChannelAckCode = "invalidRequest" | "staleView" | "unavailable";
export type ChannelAckReply = { acknowledged: true; code: null } | { acknowledged: false; code: ChannelAckCode };

export type Receipt = { accepted: true; opId: string } | { accepted: false; code: RejectCode };
export interface AckReceipt { acknowledged: boolean; code: RejectCode | null }

export class DecodeError extends Error {
  constructor(where: string) { super("Invalid bridge data: " + where); }
}

type Obj = Record<string, unknown>;
const REJECT_CODES: readonly RejectCode[] =
  ["invalidRequest", "staleView", "staleTarget", "busy", "rateLimited", "capacity", "unavailable"];
const KINDS: readonly OperationKind[] = ["projectChoose", "consentReview", "approvalReview",
  "connectionCheck", "connectionDisconnect", "turnStop", "conversationSave", "linkOpen"];
const OUTCOMES: readonly Outcome[] = ["completed", "cancelled", "failed", "stale"];
const FAILURES: readonly FailureCode[] = ["nativeUnavailable", "presentationFailed", "stateRejected",
  "persistenceFailed", "cleanupFailed", "transportUnavailable", "operationFailed"];
const CONNECTIONS: readonly ConnectionState[] = ["notConnected", "checking", "ready", "error", "locked"];
const BADGES: readonly Badge[] = ["running", "waitingForYourApproval", "stopped", "error"];
const ITEM_STATUSES: readonly ItemStatus[] = ["running", "completed", "failed", "declined"];
const CHANNEL_STATES: readonly ChannelState[] = ["ok", "saturated", "replaceRequired"];
const MARKER_STATES: readonly MarkerState[] = ["reserved", "sendAttempted", "recoveryNeeded"];
const CHANNEL_ACK_CODES: readonly ChannelAckCode[] = ["invalidRequest", "staleView", "unavailable"];
/** Contract v3.1 line 44: more than 200 conversations fails the whole snapshot. */
export const MAX_CONVERSATIONS = 200;
/** Contract v3 line 131: an MCP server or tool name shown as text is at most 256 UTF-8 bytes. */
export const MAX_MCP_NAME_BYTES = 256;
const RECEIPT_TOKEN = /^[0-9a-f]{32}$/;
const utf8 = new TextEncoder();

function record(value: unknown, where: string, required: readonly string[], optional: readonly string[] = []): Obj {
  if (typeof value !== "object" || value === null || Array.isArray(value)) throw new DecodeError(where);
  const obj = value as Obj;
  for (const key of Object.keys(obj)) {
    if (!required.includes(key) && !optional.includes(key)) throw new DecodeError(where + "." + key);
  }
  for (const key of required) if (!Object.hasOwn(obj, key)) throw new DecodeError(where + "." + key);
  return obj;
}
function str(value: unknown, where: string, max = Infinity): string {
  if (typeof value !== "string" || value.length > max) throw new DecodeError(where);
  return value;
}
function token(value: unknown, where: string, max: number): string {
  const s = str(value, where, max);
  if (!/^[A-Za-z0-9_.-]+$/.test(s)) throw new DecodeError(where);
  return s;
}
function dec(value: unknown, where: string): string {
  if (!isDecimal(value)) throw new DecodeError(where);
  return value;
}
function bool(value: unknown, where: string): boolean {
  if (typeof value !== "boolean") throw new DecodeError(where);
  return value;
}
function oneOf<T extends string>(value: unknown, set: readonly T[], where: string): T {
  if (typeof value !== "string" || !(set as readonly string[]).includes(value)) throw new DecodeError(where);
  return value as T;
}
function list<T>(value: unknown, where: string, item: (v: unknown, w: string) => T, max = 4096): T[] {
  if (!Array.isArray(value) || value.length > max) throw new DecodeError(where);
  return value.map((v, i) => item(v, `${where}[${i}]`));
}
function nullable<T>(value: unknown, f: (v: unknown) => T): T | null {
  return value === null ? null : f(value);
}
const handle = (v: unknown, w: string) => token(v, w, 64);

export function decodeDisplayText(value: unknown, where = "text"): DisplayText {
  const kind = record(value, where, ["kind"], ["text"]).kind;
  if (kind === "protected") {
    record(value, where, ["kind"]);
    return { kind: "protected" };
  }
  if (kind !== "text") throw new DecodeError(where + ".kind");
  const obj = record(value, where, ["kind", "text"]);
  return { kind: "text", text: str(obj.text, where + ".text") };
}

export function decodeSettled(value: unknown, where = "settled", withType = false): Settled {
  const keys = ["opId", "kind", "outcome", "failureCode", "ackToken"];
  const obj = record(value, where, withType ? ["type", ...keys] : keys);
  const outcome = oneOf(obj.outcome, OUTCOMES, where + ".outcome");
  const failureCode = nullable(obj.failureCode, v => oneOf(v, FAILURES, where + ".failureCode"));
  if ((outcome === "failed") !== (failureCode !== null)) throw new DecodeError(where + ".failureCode");
  return {
    opId: handle(obj.opId, where + ".opId"), kind: oneOf(obj.kind, KINDS, where + ".kind"),
    outcome, failureCode, ackToken: token(obj.ackToken, where + ".ackToken", 32),
  };
}

/** DisplayText whose text form is at most 256 UTF-8 bytes; a longer one is Rust's job to protect. */
function mcpName(value: unknown, where: string): DisplayText {
  const name = decodeDisplayText(value, where);
  if (name.kind === "text" && utf8.encode(name.text).byteLength > MAX_MCP_NAME_BYTES) throw new DecodeError(where);
  return name;
}

function decodeItem(value: unknown, w: string): DisplayItem {
  const type = record(value, w, ["type", "handle"], ["command", "status", "exitCode", "output",
    "changes", "server", "tool", "error"]).type;
  if (type === "commandExecution") {
    const o = record(value, w, ["type", "handle", "command", "status", "exitCode", "output"]);
    return { type, handle: handle(o.handle, w), command: decodeDisplayText(o.command, w + ".command"),
      status: oneOf(o.status, ITEM_STATUSES, w + ".status"), exitCode: nullable(o.exitCode, v => dec(v, w)),
      output: nullable(o.output, v => decodeDisplayText(v, w + ".output")) };
  }
  if (type === "fileChange") {
    const o = record(value, w, ["type", "handle", "status", "changes"]);
    return { type, handle: handle(o.handle, w), status: oneOf(o.status, ITEM_STATUSES, w + ".status"),
      changes: list(o.changes, w + ".changes", (c, cw) => {
        const x = record(c, cw, ["handle", "pathLabel", "outsideProject", "added", "removed", "diff"]);
        return { handle: handle(x.handle, cw), pathLabel: decodeDisplayText(x.pathLabel, cw + ".pathLabel"),
          outsideProject: bool(x.outsideProject, cw), added: nullable(x.added, v => dec(v, cw)),
          removed: nullable(x.removed, v => dec(v, cw)),
          diff: nullable(x.diff, v => decodeDisplayText(v, cw + ".diff")) };
      }) };
  }
  if (type === "mcpToolCall") {
    const o = record(value, w, ["type", "handle", "server", "tool", "status", "error"]);
    return { type, handle: handle(o.handle, w), server: mcpName(o.server, w + ".server"),
      tool: mcpName(o.tool, w + ".tool"),
      status: oneOf(o.status, ITEM_STATUSES, w + ".status"),
      error: nullable(o.error, v => decodeDisplayText(v, w + ".error")) };
  }
  // Every other item kind (webSearch, contextCompaction, …) is shown as one fixed line, never invented.
  record(value, w, ["type", "handle"]);
  str(type, w + ".type", 64);
  return { type: "unknown", handle: handle((value as Obj).handle, w) };
}

/** The conversations list is the full list (contract v3.1 line 44): one handle appears once. */
function uniqueHandles<T extends { handle: string }>(items: T[], where: string): T[] {
  if (new Set(items.map(item => item.handle)).size !== items.length) throw new DecodeError(where);
  return items;
}

export function decodeSnapshot(value: unknown): Snapshot {
  const w = "snapshot";
  const o = record(value, w, ["revision", "windowHandle", "replayNamespace", "nextActionNumber", "project",
    "connection", "activeConversationHandle", "conversations", "messages", "turn", "badge", "requests",
    "consentHandle", "consentAccepted", "sendEnabled", "operations", "rejectedActions", "preferences"], ["items"]);
  const snapshot: Snapshot = {
    revision: dec(o.revision, w + ".revision"),
    windowHandle: handle(o.windowHandle, w + ".windowHandle"),
    replayNamespace: token(o.replayNamespace, w + ".replayNamespace", 24),
    nextActionNumber: dec(o.nextActionNumber, w + ".nextActionNumber"),
    project: nullable(o.project, v => {
      const p = record(v, w + ".project", ["handle", "label", "branch"]);
      return { handle: handle(p.handle, w + ".project.handle"), label: decodeDisplayText(p.label),
        branch: nullable(p.branch, b => decodeDisplayText(b)) };
    }),
    connection: oneOf(o.connection, CONNECTIONS, w + ".connection"),
    activeConversationHandle: nullable(o.activeConversationHandle, v => handle(v, w + ".active")),
    conversations: uniqueHandles(list(o.conversations, w + ".conversations", (c, cw) => {
      const x = record(c, cw, ["handle", "title", "updatedMs"]);
      return { handle: handle(x.handle, cw), title: decodeDisplayText(x.title, cw), updatedMs: dec(x.updatedMs, cw) };
    }, MAX_CONVERSATIONS), w + ".conversations"),
    messages: list(o.messages, w + ".messages", (m, mw) => {
      const x = record(m, mw, ["handle", "role", "content"]);
      return { handle: handle(x.handle, mw), role: oneOf(x.role, ["user", "assistant", "notice"] as const, mw),
        content: decodeDisplayText(x.content, mw) };
    }, 100),
    turn: nullable(o.turn, v => {
      const t = record(v, w + ".turn", ["handle", "stopping"]);
      return { handle: handle(t.handle, w + ".turn"), stopping: bool(t.stopping, w + ".turn.stopping") };
    }),
    badge: nullable(o.badge, v => oneOf(v, BADGES, w + ".badge")),
    requests: list(o.requests, w + ".requests", (r, rw) => {
      const x = record(r, rw, ["handle", "revision", "protected", "questionCount", "answerWindowSeconds"]);
      if (x.protected !== true || x.answerWindowSeconds !== 60) throw new DecodeError(rw);
      const count = x.questionCount;
      if (!(isDecimal(count) || (typeof count === "number" && Number.isSafeInteger(count) && count >= 0))) {
        throw new DecodeError(rw + ".questionCount");
      }
      return { handle: handle(x.handle, rw), revision: dec(x.revision, rw), protected: true,
        questionCount: count as string | number, answerWindowSeconds: 60 };
    }, 32),
    consentHandle: nullable(o.consentHandle, v => handle(v, w + ".consentHandle")),
    consentAccepted: bool(o.consentAccepted, w + ".consentAccepted"),
    sendEnabled: bool(o.sendEnabled, w + ".sendEnabled"),
    operations: list(o.operations, w + ".operations", (op, ow) => {
      const x = record(op, ow, ["opId", "kind", "phase", "clientActionIds", "terminal"]);
      return { opId: handle(x.opId, ow), kind: oneOf(x.kind, KINDS, ow + ".kind"),
        phase: oneOf(x.phase, ["queued", "presented", "settled"] as const, ow + ".phase"),
        clientActionIds: list(x.clientActionIds, ow + ".ids", (id, iw) => token(id, iw, 64), 256),
        terminal: nullable(x.terminal, t => decodeSettled(t, ow + ".terminal")) };
    }, 256),
    rejectedActions: list(o.rejectedActions, w + ".rejectedActions", (r, rw) => {
      const x = record(r, rw, ["clientActionId", "notExecuted"]);
      if (x.notExecuted !== true) throw new DecodeError(rw);
      return { clientActionId: token(x.clientActionId, rw, 64), notExecuted: true };
    }, 64),
    preferences: (() => {
      const p = record(o.preferences, w + ".preferences", ["theme", "fontScale", "wrap"]);
      const scale = p.fontScale;
      if (typeof scale !== "number" || !Number.isInteger(scale) || scale < 75 || scale > 150) {
        throw new DecodeError(w + ".preferences.fontScale");
      }
      return { theme: oneOf(p.theme, ["dark", "light", "system"] as const, w + ".theme"), fontScale: scale,
        wrap: bool(p.wrap, w + ".wrap") };
    })(),
  };
  if (Object.hasOwn(o, "items")) snapshot.items = list(o.items, w + ".items", decodeItem, 512);
  return snapshot;
}

const ENVELOPE_KEYS = ["uiProtocolVersion", "viewEpoch", "attachGeneration", "connectionGeneration", "sequence",
  "seq", "channelState", "event"] as const;

/** An invoke Envelope (attach/resync reply): it has no receiptToken (contract v3.1 line 98). */
export function decodeEnvelope(value: unknown): Envelope {
  const o = record(value, "envelope", ENVELOPE_KEYS);
  if (o.uiProtocolVersion !== UI_PROTOCOL_VERSION) throw new DecodeError("envelope.uiProtocolVersion");
  const viewEpoch = dec(o.viewEpoch, "viewEpoch");
  const sequence = dec(o.sequence, "sequence");
  // The aliases must be the same strings, not just the same numbers.
  if (dec(o.attachGeneration, "attachGeneration") !== viewEpoch) throw new DecodeError("envelope.attachGeneration");
  if (dec(o.seq, "seq") !== sequence) throw new DecodeError("envelope.seq");
  const type = record(o.event, "event", ["type"], ["snapshot", "opId", "kind", "outcome", "failureCode",
    "ackToken"]).type;
  let event: UiEvent;
  if (type === "snapshot") {
    event = { type, snapshot: decodeSnapshot(record(o.event, "event", ["type", "snapshot"]).snapshot) };
  } else if (type === "operationSettled") {
    event = { type, ...decodeSettled(o.event, "event", true) };
  } else if ((DOMAIN_EVENTS as readonly unknown[]).includes(type)) {
    // Domain event payloads are not applied piecemeal: the display follows Rust's snapshots.
    record(o.event, "event", ["type"]);
    event = { type: "domain", name: type as DomainEventName };
  } else {
    throw new DecodeError("event.type");
  }
  return { uiProtocolVersion: 1, viewEpoch, attachGeneration: viewEpoch,
    connectionGeneration: dec(o.connectionGeneration, "connectionGeneration"), sequence, seq: sequence,
    channelState: oneOf(o.channelState, CHANNEL_STATES, "envelope.channelState"), event };
}

/** A channel message: an Envelope plus exactly one 32-hex receiptToken. Errors never echo the token. */
export function decodeChannelMessage(value: unknown): ChannelMessage {
  const o = record(value, "message", [...ENVELOPE_KEYS, "receiptToken"]);
  const receiptToken = o.receiptToken;
  if (typeof receiptToken !== "string" || !RECEIPT_TOKEN.test(receiptToken)) throw new DecodeError("message.receiptToken");
  const rest: Obj = {};
  for (const key of ENVELOPE_KEYS) rest[key] = o[key];
  return { envelope: decodeEnvelope(rest), receiptToken };
}

export function decodeControlReply(value: unknown): ControlReply {
  const o = record(value, "control", ["channelState", "markerState", "envelope", "code", "retryAfterMs"]);
  return {
    channelState: oneOf(o.channelState, CHANNEL_STATES, "control.channelState"),
    markerState: oneOf(o.markerState, MARKER_STATES, "control.markerState"),
    envelope: nullable(o.envelope, decodeEnvelope),
    code: nullable(o.code, v => oneOf(v, REJECT_CODES, "control.code")),
    retryAfterMs: nullable(o.retryAfterMs, v => dec(v, "control.retryAfterMs")),
  };
}

/** Anything but the two closed shapes throws; the sender then treats the batch as unknown. */
export function decodeChannelAckReply(value: unknown): ChannelAckReply {
  const o = record(value, "channelAck", ["acknowledged", "code"]);
  if (o.acknowledged === true && o.code === null) return { acknowledged: true, code: null };
  if (o.acknowledged === false) return { acknowledged: false, code: oneOf(o.code, CHANNEL_ACK_CODES, "channelAck.code") };
  throw new DecodeError("channelAck");
}

export function decodeReceipt(value: unknown): Receipt {
  const obj = record(value, "receipt", ["accepted"], ["opId", "code"]);
  if (obj.accepted === true) {
    const o = record(value, "receipt", ["accepted", "opId"]);
    return { accepted: true, opId: handle(o.opId, "receipt.opId") };
  }
  if (obj.accepted !== false) throw new DecodeError("receipt.accepted");
  const o = record(value, "receipt", ["accepted", "code"]);
  return { accepted: false, code: oneOf(o.code, REJECT_CODES, "receipt.code") };
}

export function decodeAckReceipt(value: unknown): AckReceipt {
  const o = record(value, "ack", ["acknowledged", "code"]);
  return { acknowledged: bool(o.acknowledged, "ack.acknowledged"),
    code: nullable(o.code, v => oneOf(v, REJECT_CODES, "ack.code")) };
}
