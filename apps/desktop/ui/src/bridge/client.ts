// Bridge controller: attach, ordered events, commands with frozen retry, auto-ack.
// Rust state is the only authority. The UI never decides an action ran or did not run on its own.
import { decimalCompare, decimalNext } from "./decimal";
import {
  decodeAckReceipt, decodeEnvelope, decodeReceipt, type Envelope, type RejectCode, type Settled, type Snapshot,
} from "./dto";
import { callWithTimeout, type Clock } from "./invoke";
import type { Transport } from "./transport";

export const ACK_BATCH = 64;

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

export interface ViewState {
  phase: "attaching" | "ready" | "unavailable";
  snapshot: Snapshot | null;
  controls: Readonly<Record<string, ControlStatus>>;
  /** Controls whose last action is unresolved, with its frozen target and body. */
  frozen: Readonly<Record<string, FrozenAction>>;
}

type Fields = Record<string, unknown>;
interface ActionRecord {
  command: string;
  clientActionId: string;
  targetHandle: string;
  revision: string;
  fields: Readonly<Fields>;
}
type AckState = "queued" | "inflight" | "done" | "failed";

/**
 * Commands outside the replay ledger: never locked, never frozen. Their ids live in their own
 * space, `${namespace}.safety.${n}`, a new one per click, so no ledger action can ever be judged
 * by a safety command's operation (GUARD M-2, ATLAS decision; contract wording follows in v2+).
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
  private state: ViewState = { phase: "attaching", snapshot: null, controls: {}, frozen: {} };
  private listeners = new Set<() => void>();
  private viewEpoch: string | null = null;
  private lastSequence: string | null = null;
  private attachGeneration = 0;
  private attachInFlight = false;
  private attachAgain = false;
  private namespace: string | null = null;
  private nextNumber = 0n;
  private safetyNumber = 0n;
  private records = new Map<string, ActionRecord>();
  /** Prompt records whose conversation the last snapshot did not list (GUARD m1-check L-1). */
  private missingOnce = new Set<string>();
  private acks = new Map<string, { token: string; state: AckState }>();
  private ackFlushQueued = false;
  private disposed = false;

  constructor(private readonly transport: Transport, private readonly clock: Clock) {}

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener);
    return () => { this.listeners.delete(listener); };
  };
  getState = (): ViewState => this.state;

  dispose(): void {
    this.disposed = true;
    this.attachGeneration++;
    this.listeners.clear();
  }

  /** Attach or resync. Only one attach runs at a time; triggers during it cause one more attach. */
  attach(): void {
    if (this.disposed) return;
    if (this.attachInFlight) {
      this.attachAgain = true;
      return;
    }
    this.attachInFlight = true;
    const generation = ++this.attachGeneration;
    this.set({ ...this.state, phase: this.state.snapshot ? this.state.phase : "attaching" });
    void callWithTimeout(this.clock, () => this.transport.attach({ protocolVersion: 1 }, message => {
      if (generation === this.attachGeneration) this.onMessage(message);
    })).then(result => {
      this.attachInFlight = false;
      if (this.disposed || generation !== this.attachGeneration) return;
      let envelope: Envelope | null = null;
      if (result.kind === "ok") {
        try { envelope = decodeEnvelope(result.value); } catch { envelope = null; }
      }
      if (!envelope || envelope.event.type !== "snapshot") {
        this.attachGeneration++;
        this.set({ ...this.state, phase: "unavailable" });
        this.attachAgain = false;
        return;
      }
      this.viewEpoch = envelope.viewEpoch;
      this.lastSequence = envelope.sequence;
      this.clearAcksForEpoch();
      this.applySnapshot(envelope.event.snapshot);
      if (this.attachAgain) {
        this.attachAgain = false;
        this.attach();
      }
    });
  }

  private onMessage(message: unknown): void {
    if (this.disposed) return;
    let envelope: Envelope;
    try { envelope = decodeEnvelope(message); } catch { this.attach(); return; }
    if (this.attachInFlight || this.viewEpoch === null || this.lastSequence === null) return;
    if (envelope.viewEpoch !== this.viewEpoch) {
      // An older epoch is dropped; a newer one means the view moved on without us.
      if (decimalCompare(envelope.viewEpoch, this.viewEpoch) > 0) this.attach();
      return;
    }
    if (envelope.sequence !== decimalNext(this.lastSequence)) {
      if (decimalCompare(envelope.sequence, this.lastSequence) > 0) this.attach();
      return;
    }
    this.lastSequence = envelope.sequence;
    const event = envelope.event;
    if (event.type === "snapshot") this.applySnapshot(event.snapshot);
    else if (event.type === "operationSettled") this.applySettled(event);
    else this.attach();
  }

  private applySnapshot(snapshot: Snapshot): void {
    if (this.namespace !== snapshot.replayNamespace) {
      this.namespace = snapshot.replayNamespace;
      this.nextNumber = BigInt(snapshot.nextActionNumber);
      this.records.clear();
    } else if (BigInt(snapshot.nextActionNumber) > this.nextNumber) {
      this.nextNumber = BigInt(snapshot.nextActionNumber);
    }
    const controls: Record<string, ControlStatus> = { ...this.state.controls };
    for (const [key, record] of this.records) {
      const current = controls[key];
      if (current?.status !== "unknown" && current?.status !== "timeout") continue;
      const resolved = this.resolveFromSnapshot(snapshot, record.clientActionId);
      if (!resolved) continue;
      controls[key] = resolved;
      this.records.delete(key);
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
    this.set({ ...this.state, phase: "ready", snapshot, controls });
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
    let record = safety ? undefined : this.records.get(controlKey);
    if (record && (record.command !== command || record.targetHandle !== targetHandle
      || !sameValue(record.fields, fields))) return false;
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
      record = Object.freeze({ command, clientActionId, targetHandle, revision, fields: Object.freeze({ ...fields }) });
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
        // The rejection may belong to a reply that was lost earlier: resolve it from the next snapshot.
        this.setControl(controlKey, { status: "unknown" });
        this.attach();
        return;
      }
      this.records.delete(controlKey);
      this.setControl(controlKey, { status: "notExecuted", code: receipt.code });
    });
    return true;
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
