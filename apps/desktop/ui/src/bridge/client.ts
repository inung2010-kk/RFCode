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

export interface ViewState {
  phase: "attaching" | "ready" | "unavailable";
  snapshot: Snapshot | null;
  controls: Readonly<Record<string, ControlStatus>>;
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

/** Commands outside the replay ledger: never locked, a new clientActionId per click. */
const SAFETY_COMMANDS = new Set(["rf_turn_stop", "rf_connection_disconnect"]);

export class BridgeClient {
  private state: ViewState = { phase: "attaching", snapshot: null, controls: {} };
  private listeners = new Set<() => void>();
  private viewEpoch: string | null = null;
  private lastSequence: string | null = null;
  private attachGeneration = 0;
  private attachInFlight = false;
  private attachAgain = false;
  private namespace: string | null = null;
  private nextNumber = 0n;
  private records = new Map<string, ActionRecord>();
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
    for (const operation of snapshot.operations) {
      if (operation.terminal) this.queueAck(operation.terminal);
      for (const [key, control] of Object.entries(controls)) {
        if (control.status === "accepted" && control.opId === operation.opId && operation.terminal) {
          controls[key] = { status: "idle" };
        }
      }
    }
    this.set({ phase: "ready", snapshot, controls });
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

  /**
   * Run one command. Re-running a control whose last attempt timed out or is unresolved resends the
   * same clientActionId and the same frozen body; only viewEpoch is refreshed.
   */
  run(controlKey: string, command: string, targetHandle: string, revision: string, fields: Fields = {}): void {
    const snapshot = this.state.snapshot;
    if (this.disposed || !snapshot || this.viewEpoch === null || this.namespace === null) return;
    const safety = SAFETY_COMMANDS.has(command);
    if (!safety && this.isPending(controlKey)) return;
    let record = safety ? undefined : this.records.get(controlKey);
    if (record && record.command !== command) record = undefined;
    if (!record) {
      // Numbers are canonical positive decimals. Safety commands do not consume a ledger number.
      if (this.nextNumber < 1n) this.nextNumber = 1n;
      const clientActionId = `${this.namespace}.${this.nextNumber}`;
      if (!safety) this.nextNumber += 1n;
      record = Object.freeze({ command, clientActionId, targetHandle, revision, fields: Object.freeze({ ...fields }) });
      if (!safety) this.records.set(controlKey, record);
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
  }

  /** Forget a resolved control message after the user acknowledged or changed it. */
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
    this.state = next;
    for (const listener of this.listeners) listener();
  }
}
