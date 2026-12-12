// Bridge controller: attach, ordered events, channel receipts, bounded resync, commands with
// frozen retry, auto-ack. Rust state is the only authority. The UI never decides an action ran or
// did not run on its own. Contract: FORGE UI v3.1 (4dced2c3…) with v3.2 M1/L1 (bf0c6f2b…).
import { ReceiptSender, resyncRequest } from "./control";
import { decimalCompare, decimalNext } from "./decimal";
import {
  decodeAckReceipt, decodeChannelMessage, decodeControlReply, decodeReceipt, type ChannelMessage,
  type ChannelState, type ControlReply, type RejectCode, type Settled, type Snapshot,
} from "./dto";
import { callWithTimeout, type Clock } from "./invoke";
import type { Transport } from "./transport";

export const ACK_BATCH = 64;
/** Channel messages kept while an attach reply is outstanding (Rust has at most 64 outstanding). */
export const MAX_EARLY_MESSAGES = 64;

export type ControlStatus =
  | { status: "idle" }
  | { status: "pending" }
  | { status: "accepted"; opId: string }
  | { status: "timeout" }
  | { status: "notExecuted"; code: RejectCode | null }
  | { status: "unknown" };

/** An unresolved action: a retry resends exactly this target and body (GUARD H-1). */
export interface FrozenAction {
  readonly targetHandle: string;
  readonly fields: Readonly<Record<string, unknown>>;
}

/**
 * current: the last applied snapshot is in step with the channel.
 * recovering: an update was missed; a resync or Rust's next pushed snapshot will catch up.
 * stale: automatic recovery is spent or failed; the user may press "Refresh display".
 */
export type DisplayState = "current" | "recovering" | "stale";

export interface ViewState {
  phase: "attaching" | "ready" | "unavailable";
  /**
   * Why phase is unavailable. rejected: the attach call was refused at once (the IPC promise rejected
   * before the 5000 ms limit), so waiting will not help. noResponse: everything else (timeout, or a
   * reply that carried no snapshot). Null while not unavailable. The UI never shows the error itself.
   */
  failure: "noResponse" | "rejected" | null;
  snapshot: Snapshot | null;
  controls: Readonly<Record<string, ControlStatus>>;
  /** Controls whose last action is unresolved, with its frozen target and body. */
  frozen: Readonly<Record<string, FrozenAction>>;
  /** Transport state from Rust. replaceRequired is final for this window: only native recovery helps. */
  channelState: ChannelState;
  display: DisplayState;
}

type Fields = Record<string, unknown>;
interface ActionRecord {
  command: string;
  clientActionId: string;
  targetHandle: string;
  revision: string;
  fields: Readonly<Fields>;
  /** 1 for the user's click, 2 for the one automatic retry after a stale revision (BUG-G51-2 E). */
  attempt: 1 | 2;
  /** The project handle the user saw when the action was made (null: no project). */
  project: string | null;
}

/**
 * BUG-G51-2 E (GUARD/ATLAS): window-level actions that do not act on what the user is looking at.
 * When Rust refuses one only because the window's revision moved on (staleTarget) and its snapshot
 * proves it did not run, it is sent once more against the fresh snapshot, and only while the window
 * and project are the same. The revision check itself is unchanged.
 */
const RETRY_ONCE_ON_STALE = new Set(["rf_conversation_create", "rf_project_choose"]);

/** One local debug line about an action Rust did not run: never shown, no path, no body. */
export interface RejectNote { command: string; code: RejectCode | null; attempt: 1 | 2 }
export type RejectLog = (note: RejectNote) => void;
/** Development builds only (the web inspector console); a release build logs nothing. */
export const localRejectLog: RejectLog = note => {
  if (import.meta.env.DEV) console.debug(`[rf] not run: ${note.command} code=${note.code ?? "none"} attempt=${note.attempt}`);
};
type AckState = "queued" | "inflight" | "done" | "failed";

/**
 * Commands outside the replay ledger: never locked, never frozen. Their ids live in their own
 * space, `${namespace}.safety.${n}` (contract v3.1 line 34), a new one per click, so no ledger
 * action can ever be judged by a safety command's operation.
 */
const SAFETY_COMMANDS = new Set(["rf_turn_stop", "rf_connection_disconnect"]);

/** Structural equality of JSON-like request fields (key order does not matter). */
function sameValue(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (typeof a !== "object" || typeof b !== "object" || a === null || b === null) return false;
  if (Array.isArray(a) !== Array.isArray(b)) return false;
  const ka = Object.keys(a), kb = Object.keys(b);
  if (ka.length !== kb.length) return false;
  return ka.every(k => Object.prototype.hasOwnProperty.call(b, k)
    && sameValue((a as Record<string, unknown>)[k], (b as Record<string, unknown>)[k]));
}

export class BridgeClient {
  private state: ViewState = {
    phase: "attaching", failure: null, snapshot: null, controls: {}, frozen: {}, channelState: "ok", display: "current",
  };
  private listeners = new Set<() => void>();
  /** The current attach generation; attachGeneration always equals it (contract v3.1 line 38). */
  private viewEpoch: string | null = null;
  private lastSequence: string | null = null;
  /** Local count of attach calls. Messages from an older call's channel are ignored. */
  private attachCall = 0;
  /** One control call (attach or resync) at a time; never retried automatically. */
  private controlInFlight: "attach" | "resync" | null = null;
  private early: unknown[] = [];
  private earlyOverflow = false;
  /** One automatic recovery per episode; a snapshot pushed on the channel ends the episode. */
  private autoRecoveryUsed = false;
  /** ATLAS L-2: a domain event was acked but not applied; only a newer snapshot makes the display current. */
  private unapplied = false;
  private sender: ReceiptSender | null = null;
  private namespace: string | null = null;
  private nextNumber = 0n;
  private safetyNumber = 0n;
  private records = new Map<string, ActionRecord>();
  /** Prompt records whose conversation the last snapshot did not list (GUARD m1-check L-1). */
  private missingOnce = new Set<string>();
  private acks = new Map<string, { token: string; state: AckState }>();
  private ackFlushQueued = false;
  private disposed = false;
  /** clientActionIds whose own receipt was staleTarget: the only rejections that may be retried. */
  private staleReceipts = new Set<string>();

  constructor(
    private readonly transport: Transport,
    private readonly clock: Clock,
    private readonly rejectLog: RejectLog = localRejectLog,
  ) {}

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  getState = (): ViewState => this.state;

  dispose(): void {
    this.disposed = true;
    this.attachCall++;
    this.sender?.close();
    this.sender = null;
    this.early = [];
    this.listeners.clear();
  }

  private get replaceRequired(): boolean {
    return this.state.channelState === "replaceRequired";
  }

  /**
   * Attach: a new channel and a new generation. Only one control call runs at a time; a trigger
   * while one runs is dropped (its reply carries the newest snapshot). No automatic retry.
   */
  attach(): void {
    if (this.disposed || this.controlInFlight !== null || this.replaceRequired) return;
    this.controlInFlight = "attach";
    const call = ++this.attachCall;
    this.early = [];
    this.earlyOverflow = false;
    this.set({ ...this.state, phase: this.state.snapshot ? this.state.phase : "attaching", failure: null });
    void callWithTimeout(this.clock, () => this.transport.attach({ protocolVersion: 1 }, message => {
      if (call === this.attachCall) this.onMessage(message);
    })).then(result => {
      if (this.disposed || call !== this.attachCall) return;
      this.controlInFlight = null;
      const reply = this.controlReply(result);
      const envelope = reply?.envelope ?? null;
      if (!reply || reply.code !== null || !envelope || envelope.event.type !== "snapshot") {
        // The channel of a failed attach is never used: its later messages are ignored.
        this.attachCall++;
        this.early = [];
        this.controlFailed(reply, result.kind === "error" ? "rejected" : "noResponse");
        return;
      }
      if (this.viewEpoch !== envelope.viewEpoch) {
        this.sender?.close();
        this.sender = new ReceiptSender(this.transport, this.clock, envelope.viewEpoch, () => this.recoveryNeeded());
        this.viewEpoch = envelope.viewEpoch;
        this.clearAcksForEpoch();
      }
      this.lastSequence = envelope.sequence;
      this.setChannelState(reply.channelState);
      this.applySnapshot(envelope.event.snapshot, "current");
      const early = this.early, overflow = this.earlyOverflow;
      this.early = [];
      this.earlyOverflow = false;
      for (const message of early) this.onMessage(message);
      if (overflow) this.recoveryNeeded();
    });
  }

  /**
   * Manual "Refresh display": one rf_ui_resync (or attach before the first snapshot). False when
   * nothing was sent: a control call is running, or only native recovery can help.
   */
  refreshDisplay(): boolean {
    if (this.disposed || this.controlInFlight !== null || this.replaceRequired) return false;
    if (this.viewEpoch === null) this.attach();
    else this.resync();
    return true;
  }

  /** rf_ui_resync for the current generation. The reply's snapshot is applied only if not older. */
  private resync(): void {
    const viewEpoch = this.viewEpoch;
    if (this.disposed || this.controlInFlight !== null || this.replaceRequired || viewEpoch === null) return;
    this.controlInFlight = "resync";
    const call = this.attachCall;
    this.set({ ...this.state, display: "recovering" });
    void callWithTimeout(this.clock, () => this.transport.invoke("rf_ui_resync", resyncRequest(viewEpoch, viewEpoch)))
      .then(result => {
        if (this.disposed || call !== this.attachCall) return;
        this.controlInFlight = null;
        const reply = this.controlReply(result);
        if (reply?.code === "staleView" && reply.channelState !== "replaceRequired") {
          // The generation moved on: a new attach is the only way back (still one call at a time).
          this.attach();
          return;
        }
        const envelope = reply?.envelope ?? null;
        if (reply && envelope && envelope.viewEpoch !== this.viewEpoch) {
          // GUARD v3-m L-1: a snapshot of another generation carries no state for this one;
          // only the final replaceRequired is taken.
          this.controlFailed(reply.channelState === "replaceRequired" ? reply : null);
          return;
        }
        if (!reply || reply.code !== null || !envelope || envelope.event.type !== "snapshot") {
          this.controlFailed(reply);
          return;
        }
        const current = this.lastSequence === null || decimalCompare(envelope.sequence, this.lastSequence) >= 0;
        // GUARD v3-m L-1: the same order rule as onMessage (M-1). A reply older than a pushed message
        // carries a state that is already over (it must not turn a newer saturated back into ok).
        if (current || reply.channelState === "replaceRequired") this.setChannelState(reply.channelState);
        if (current) {
          this.lastSequence = envelope.sequence;
          this.applySnapshot(envelope.event.snapshot, "current");
        } else {
          // A pushed snapshot overtook the reply. lastSequence may also have moved on through a domain
          // event that was never applied: then the display is still out of date.
          this.set({ ...this.state, display: this.unapplied ? "stale" : "current" });
        }
      });
  }

  private controlReply(result: { kind: string; value?: unknown }): ControlReply | null {
    if (result.kind !== "ok") return null;
    try { return decodeControlReply(result.value); } catch { return null; }
  }

  private controlFailed(reply: ControlReply | null, failure: "noResponse" | "rejected" = "noResponse"): void {
    if (reply) this.setChannelState(reply.channelState);
    if (this.state.snapshot) this.set({ ...this.state, display: "stale" });
    else this.set({ ...this.state, phase: "unavailable", failure, display: "stale" });
  }

  /** replaceRequired is sticky: once Rust says so, no web call can bring the window back. */
  private setChannelState(next: ChannelState): void {
    if (this.replaceRequired || this.state.channelState === next) return;
    this.set({ ...this.state, channelState: next });
  }

  /**
   * Something was missed (gap, resyncRequired, undecodable message, unknown/false channel ack,
   * stale command). One automatic resync per episode; after that the user decides. While Rust
   * reports saturated, it pushes a fresh snapshot itself once credit is back, so nothing is sent.
   */
  private recoveryNeeded(): void {
    if (this.disposed || this.replaceRequired) return;
    if (this.state.channelState === "saturated") {
      if (this.state.display === "current") this.set({ ...this.state, display: "recovering" });
      return;
    }
    if (this.controlInFlight !== null) return;
    if (this.autoRecoveryUsed || this.viewEpoch === null) {
      this.set({ ...this.state, display: "stale" });
      return;
    }
    this.autoRecoveryUsed = true;
    this.resync();
  }

  private onMessage(message: unknown): void {
    if (this.disposed) return;
    if (this.controlInFlight === "attach") {
      // Applied after the attach reply, so nothing is lost and nothing is applied twice.
      if (this.early.length < MAX_EARLY_MESSAGES) this.early.push(message);
      else this.earlyOverflow = true;
      return;
    }
    let decoded: ChannelMessage;
    try { decoded = decodeChannelMessage(message); } catch { this.recoveryNeeded(); return; }
    const { envelope } = decoded;
    if (this.viewEpoch === null || this.lastSequence === null) return;
    if (envelope.viewEpoch !== this.viewEpoch) {
      // An older generation is ignored; a newer one means the view moved on without us.
      if (decimalCompare(envelope.viewEpoch, this.viewEpoch) > 0) {
        if (!this.autoRecoveryUsed) {
          this.autoRecoveryUsed = true;
          this.attach();
        } else {
          this.set({ ...this.state, display: "stale" });
        }
      }
      return;
    }
    const event = envelope.event;
    const order = decimalCompare(envelope.sequence, this.lastSequence);
    // GUARD v3 M-1: an old message (an early one replayed after the attach reply, or a duplicate)
    // carries a state that is already over; it must not overwrite the newer attach/resync state.
    // replaceRequired is final, so it is taken from any message of this generation.
    if (order > 0 || envelope.channelState === "replaceRequired") this.setChannelState(envelope.channelState);
    if (order <= 0) {
      // Taken off the queue and deliberately dropped: already covered by a newer applied snapshot
      // (or seen before). ATLAS L-1: acked once (the sender remembers recent seqs).
      this.consumed(decoded);
      return;
    }
    if (event.type === "snapshot") {
      // A full snapshot is authoritative even across a gap, and ends a recovery episode.
      this.lastSequence = envelope.sequence;
      this.autoRecoveryUsed = false;
      this.applySnapshot(event.snapshot, "current");
      this.consumed(decoded);
      return;
    }
    if (envelope.sequence !== decimalNext(this.lastSequence)) {
      // A gap: Rust dropped increments (saturated) or a message was lost. The increment cannot be
      // applied; it was taken off the queue and dropped, so its proof is sent once (ATLAS L-1),
      // and the gap asks for recovery.
      this.consumed(decoded);
      this.recoveryNeeded();
      return;
    }
    this.lastSequence = envelope.sequence;
    if (event.type === "operationSettled") this.applySettled(event);
    this.consumed(decoded);
    if (event.type !== "domain") return;
    // Domain events are not applied piecemeal: Rust's pushed snapshot carries them. Until one
    // arrives the display is out of date (ATLAS L-2). resyncRequired asks for one bounded resync.
    this.unapplied = true;
    if (event.name === "resyncRequired") this.recoveryNeeded();
    else this.markOutOfDate();
  }

  /** ATLAS L-2: show "out of date" with Refresh. A running control call's reply decides instead. */
  private markOutOfDate(): void {
    if (this.controlInFlight !== null || this.state.display === "stale") return;
    this.set({ ...this.state, display: "stale" });
  }

  /** v3.2 M1 / ATLAS L-1: a proof is enqueued once the message was decoded and applied, or deliberately dropped. */
  private consumed(message: ChannelMessage): void {
    this.sender?.enqueue(message.envelope.sequence, message.receiptToken);
  }

  /** Receipt sender counts for tests; never a token. */
  receiptStats(): { pending: number; inFlight: number; unknown: number } | null {
    return this.sender?.stats() ?? null;
  }

  private applySnapshot(snapshot: Snapshot, display: DisplayState): void {
    this.unapplied = false;
    if (this.namespace !== snapshot.replayNamespace) {
      this.namespace = snapshot.replayNamespace;
      this.nextNumber = BigInt(snapshot.nextActionNumber);
      this.records.clear();
      this.staleReceipts.clear();
    } else if (BigInt(snapshot.nextActionNumber) > this.nextNumber) {
      this.nextNumber = BigInt(snapshot.nextActionNumber);
    }
    const controls: Record<string, ControlStatus> = { ...this.state.controls };
    const retries: [string, ActionRecord][] = [];
    for (const [key, record] of this.records) {
      const current = controls[key];
      if (current?.status !== "unknown" && current?.status !== "timeout") continue;
      const resolved = this.resolveFromSnapshot(snapshot, record.clientActionId);
      if (!resolved) continue;
      this.records.delete(key);
      const stale = this.staleReceipts.delete(record.clientActionId);
      if (resolved.status === "notExecuted" && stale && this.mayRetry(record, snapshot)) {
        // Rust proved the first try did not run, so sending a new id cannot run it twice.
        retries.push([key, record]);
        controls[key] = { status: "pending" };
        continue;
      }
      if (resolved.status === "notExecuted") this.rejectLog({ command: record.command, code: stale ? "staleTarget" : null, attempt: record.attempt });
      controls[key] = resolved;
    }
    // GUARD recheck M-1: a prompt whose conversation is gone can never be retried, and Rust may
    // never report it. Its record is let go; the control keeps "no answer" (never notExecuted).
    // GUARD m1-check L-1: only after two snapshots in a row miss it, so one partial list never
    // releases the frozen body.
    const missing = new Set<string>();
    for (const [key, record] of this.records) {
      if (record.command !== "rf_prompt_submit"
        || snapshot.conversations.some(c => c.handle === record.targetHandle)) continue;
      if (!this.missingOnce.has(key)) {
        missing.add(key);
        continue;
      }
      this.records.delete(key);
      if (controls[key]?.status === "pending") controls[key] = { status: "unknown" };
    }
    this.missingOnce = missing;
    for (const operation of snapshot.operations) {
      if (operation.terminal) this.queueAck(operation.terminal);
      for (const [key, control] of Object.entries(controls)) {
        if (control.status === "accepted" && control.opId === operation.opId && operation.terminal) {
          controls[key] = { status: "idle" };
        }
      }
    }
    this.set({ ...this.state, phase: "ready", failure: null, snapshot, controls, display });
    for (const [key, record] of retries) {
      this.rejectLog({ command: record.command, code: "staleTarget", attempt: 1 });
      this.send(key, record.command, snapshot.windowHandle, snapshot.revision, { ...record.fields }, 2);
    }
  }

  /** BUG-G51-2 E: one retry, only for a window-level action, and only in the same window and project. */
  private mayRetry(record: ActionRecord, snapshot: Snapshot): boolean {
    return record.attempt === 1
      && RETRY_ONCE_ON_STALE.has(record.command)
      && record.targetHandle === snapshot.windowHandle
      && record.project === (snapshot.project?.handle ?? null);
  }

  /** ADR r2.3 L-1: "not executed" only with Rust evidence; an operation proves it was received. */
  private resolveFromSnapshot(snapshot: Snapshot, clientActionId: string): ControlStatus | null {
    if (snapshot.rejectedActions.some(r => r.clientActionId === clientActionId)) {
      return { status: "notExecuted", code: null };
    }
    const operation = snapshot.operations.find(op => op.clientActionIds.includes(clientActionId));
    if (operation) return operation.terminal ? { status: "idle" } : { status: "accepted", opId: operation.opId };
    return null;
  }

  private applySettled(settled: Settled): void {
    const snapshot = this.state.snapshot;
    if (!snapshot) return;
    const operations = snapshot.operations.map(op => op.opId === settled.opId
      ? { ...op, phase: "settled" as const, terminal: settled } : op);
    const controls: Record<string, ControlStatus> = { ...this.state.controls };
    for (const [key, control] of Object.entries(controls)) {
      if (control.status === "accepted" && control.opId === settled.opId) controls[key] = { status: "idle" };
    }
    this.set({ ...this.state, snapshot: { ...snapshot, operations }, controls });
    this.queueAck(settled);
  }

  private clearAcksForEpoch(): void {
    for (const [opId, ack] of this.acks) if (ack.state !== "done") this.acks.delete(opId);
  }

  private queueAck(settled: Settled): void {
    const existing = this.acks.get(settled.opId);
    if (existing && existing.token === settled.ackToken) return;
    this.acks.set(settled.opId, { token: settled.ackToken, state: "queued" });
    if (this.ackFlushQueued) return;
    this.ackFlushQueued = true;
    queueMicrotask(() => { this.ackFlushQueued = false; this.flushAcks(); });
  }

  private flushAcks(): void {
    if (this.disposed || this.viewEpoch === null) return;
    const queued = [...this.acks].filter(([, ack]) => ack.state === "queued");
    for (let start = 0; start < queued.length; start += ACK_BATCH) {
      const batch = queued.slice(start, start + ACK_BATCH);
      for (const [, ack] of batch) ack.state = "inflight";
      const request = {
        viewEpoch: this.viewEpoch,
        acknowledgements: batch.map(([opId, ack]) => ({ opId, ackToken: ack.token })),
      };
      void callWithTimeout(this.clock, () => this.transport.invoke("rf_operation_ack", request)).then(result => {
        let acknowledged = false;
        if (result.kind === "ok") {
          try { acknowledged = decodeAckReceipt(result.value).acknowledged; } catch { acknowledged = false; }
        }
        // No retry loop: a failed ack waits for the next epoch's snapshot to re-offer its token.
        for (const [opId, ack] of batch) {
          const current = this.acks.get(opId);
          if (current === ack) ack.state = acknowledged ? "done" : "failed";
        }
      });
    }
  }

  /** Is this control locked by a request in flight? Safety controls are never locked. */
  isPending(controlKey: string): boolean {
    return this.state.controls[controlKey]?.status === "pending";
  }

  /** The frozen target and body of a control's unresolved action, or null. */
  frozenAction(controlKey: string): FrozenAction | null {
    return this.state.frozen[controlKey] ?? null;
  }

  /**
   * Run one command; false when nothing was sent. Re-running a control whose last attempt timed
   * out or is unresolved resends the same clientActionId and the same frozen body; only viewEpoch
   * is refreshed. GUARD H-1: a different target or body is refused, never swapped for the frozen
   * one. Only Rust evidence (accepted, or notExecuted) releases the record.
   */
  run(controlKey: string, command: string, targetHandle: string, revision: string, fields: Fields = {}): boolean {
    const snapshot = this.state.snapshot;
    if (this.disposed || !snapshot || this.viewEpoch === null || this.namespace === null) return false;
    const safety = SAFETY_COMMANDS.has(command);
    if (!safety && this.isPending(controlKey)) return false;
    const record = safety ? undefined : this.records.get(controlKey);
    if (record && (record.command !== command || record.targetHandle !== targetHandle
      || !sameValue(record.fields, fields))) return false;
    this.send(controlKey, command, targetHandle, revision, fields, 1, record);
    return true;
  }

  /** Send a new action (a new id unless `existing` is resent) and settle its control from the reply. */
  private send(
    controlKey: string, command: string, targetHandle: string, revision: string, fields: Fields,
    attempt: 1 | 2, existing?: ActionRecord,
  ): void {
    const safety = SAFETY_COMMANDS.has(command);
    let record = existing;
    if (!record) {
      // Ledger numbers are canonical positive decimals; safety ids never take one.
      let clientActionId: string;
      if (safety) {
        this.safetyNumber += 1n;
        clientActionId = `${this.namespace}.safety.${this.safetyNumber}`;
      } else {
        if (this.nextNumber < 1n) this.nextNumber = 1n;
        clientActionId = `${this.namespace}.${this.nextNumber}`;
        this.nextNumber += 1n;
      }
      const project = this.state.snapshot?.project?.handle ?? null;
      record = Object.freeze({
        command, clientActionId, targetHandle, revision, fields: Object.freeze({ ...fields }), attempt, project,
      });
      if (!safety) {
        this.records.set(controlKey, record);
        this.missingOnce.delete(controlKey);
      }
    }
    const request = {
      context: {
        viewEpoch: this.viewEpoch, clientActionId: record.clientActionId,
        targetHandle: record.targetHandle, revision: record.revision,
      },
      ...record.fields,
    };
    const sent = record;
    if (!safety) this.setControl(controlKey, { status: "pending" });
    void callWithTimeout(this.clock, () => this.transport.invoke(command, request)).then(result => {
      if (this.disposed || safety) return;
      if (this.records.get(controlKey) !== sent) return;
      if (result.kind !== "ok") {
        this.setControl(controlKey, { status: result.kind === "timeout" ? "timeout" : "unknown" });
        return;
      }
      let receipt;
      try { receipt = decodeReceipt(result.value); } catch {
        this.setControl(controlKey, { status: "unknown" });
        return;
      }
      if (receipt.accepted) {
        this.records.delete(controlKey);
        this.setControl(controlKey, { status: "accepted", opId: receipt.opId });
        return;
      }
      if (receipt.code === "staleTarget" || receipt.code === "staleView") {
        // The rejection may belong to a reply that was lost earlier: resolve it from the next
        // snapshot (pushed by Rust, or one bounded resync; never an unbounded attach loop).
        if (receipt.code === "staleTarget") this.staleReceipts.add(sent.clientActionId);
        this.setControl(controlKey, { status: "unknown" });
        this.recoveryNeeded();
        return;
      }
      this.records.delete(controlKey);
      this.rejectLog({ command, code: receipt.code, attempt: sent.attempt });
      this.setControl(controlKey, { status: "notExecuted", code: receipt.code });
    });
  }

  /**
   * Forget a control message after the user acknowledged it. An unresolved action stays frozen
   * (GUARD H-1): it is discarded only with Rust's notExecuted evidence, never before.
   */
  clearControl(controlKey: string): void {
    const control = this.state.controls[controlKey];
    if (!control || control.status === "pending" || control.status === "accepted") return;
    if (control.status === "notExecuted") this.records.delete(controlKey);
    const controls = { ...this.state.controls };
    delete controls[controlKey];
    this.set({ ...this.state, controls });
  }

  private setControl(controlKey: string, status: ControlStatus): void {
    this.set({ ...this.state, controls: { ...this.state.controls, [controlKey]: status } });
  }

  private set(next: ViewState): void {
    const frozen: Record<string, FrozenAction> = {};
    for (const [key, record] of this.records) frozen[key] = { targetHandle: record.targetHandle, fields: record.fields };
    this.state = { ...next, frozen };
    for (const listener of this.listeners) listener();
  }
}
