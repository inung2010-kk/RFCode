// Control lane requests (FORGE UI contract v3.1 lines 82-83) and the channel receipt sender
// (v3.2 M1/L1, approved). Neither request has a context or clientActionId.
//
// A receiptToken lives only in this module's private fields while it waits to be sent. It is
// never copied into view state, never logged and never put in an error message.
import { decimalCompare, isDecimal } from "./decimal";
import { decodeChannelAckReply } from "./dto";
import { callWithTimeout, type Clock } from "./invoke";
import { commandBody } from "./raw";
import type { Transport } from "./transport";

/** v3.1 line 100: 1 to 32 pairs per rf_channel_ack. */
export const CHANNEL_ACK_MAX_PAIRS = 32;
/** v3.2 M1: at most 64 proofs waiting per generation (Rust keeps at most 64 outstanding). */
export const MAX_PENDING_PROOFS = 64;
/** Recently enqueued seqs remembered per generation, so a message seen twice is acked once. */
const RECENT_SEQS = 256;
const RECEIPT_TOKEN = /^[0-9a-f]{32}$/;

export class ControlRequestError extends Error {}

export interface ChannelReceipt { readonly seq: string; readonly receiptToken: string }
export interface ChannelAckRequest {
  readonly viewEpoch: string; readonly attachGeneration: string; readonly receipts: readonly ChannelReceipt[];
}
export interface ResyncRequest { readonly viewEpoch: string; readonly attachGeneration: string }

function generation(viewEpoch: string, attachGeneration: string): void {
  if (!isDecimal(viewEpoch) || attachGeneration !== viewEpoch) throw new ControlRequestError("generation");
}

/** rf_ui_resync request: {viewEpoch, attachGeneration}, nothing else. */
export function resyncRequest(viewEpoch: string, attachGeneration: string): ResyncRequest {
  generation(viewEpoch, attachGeneration);
  return Object.freeze({ viewEpoch, attachGeneration });
}

/**
 * rf_channel_ack request: 1..32 pairs, no repeated seq or token, whole raw body within 4096 bytes.
 * The result is frozen: a batch never changes after it is built (v3.2 M1).
 */
export function channelAckRequest(viewEpoch: string, attachGeneration: string,
  receipts: readonly ChannelReceipt[]): ChannelAckRequest {
  generation(viewEpoch, attachGeneration);
  if (receipts.length < 1 || receipts.length > CHANNEL_ACK_MAX_PAIRS) throw new ControlRequestError("receipts");
  const seqs = new Set<string>(), tokens = new Set<string>();
  const copy = receipts.map(r => {
    if (!isDecimal(r.seq) || typeof r.receiptToken !== "string" || !RECEIPT_TOKEN.test(r.receiptToken)) {
      throw new ControlRequestError("receipt");
    }
    seqs.add(r.seq);
    tokens.add(r.receiptToken);
    return Object.freeze({ seq: r.seq, receiptToken: r.receiptToken });
  });
  if (seqs.size !== copy.length || tokens.size !== copy.length) throw new ControlRequestError("duplicate");
  const request = Object.freeze({ viewEpoch, attachGeneration, receipts: Object.freeze(copy) });
  try { commandBody("rf_channel_ack", request); } catch { throw new ControlRequestError("size"); }
  return request;
}

/**
 * Sends consumption proofs for one attach generation. One batch in flight at a time. A batch whose
 * answer is false, unknown, late or malformed is never resent and never mixed with new proofs:
 * its seqs move to a closed set and `onRecoveryNeeded` asks the client for a bounded resync.
 */
export class ReceiptSender {
  private pending: ChannelReceipt[] = [];
  private inFlight: ChannelAckRequest | null = null;
  /** Seqs whose proof was enqueued in this generation (pending, sent, settled or unknown). */
  private recent: string[] = [];
  private recentSet = new Set<string>();
  private unknownSeqs = new Set<string>();
  private flushQueued = false;
  private closed = false;

  constructor(
    private readonly transport: Transport,
    private readonly clock: Clock,
    readonly viewEpoch: string,
    private readonly onRecoveryNeeded: () => void,
  ) {}

  /** Generation change or dispose: drop pending, in-flight and unknown proofs; ignore old replies. */
  close(): void {
    this.closed = true;
    this.pending = [];
    this.inFlight = null;
    this.unknownSeqs.clear();
  }

  /** Counts for tests and diagnostics. Never exposes a token. */
  stats(): { pending: number; inFlight: number; unknown: number } {
    return { pending: this.pending.length, inFlight: this.inFlight?.receipts.length ?? 0, unknown: this.unknownSeqs.size };
  }

  /** Called only after the channel message was decoded and applied (or superseded). */
  enqueue(seq: string, receiptToken: string): void {
    if (this.closed || this.recentSet.has(seq)) return;
    this.remember(seq);
    if (this.pending.length >= MAX_PENDING_PROOFS) {
      // More than Rust can have outstanding: something is wrong. Do not grow; recover instead.
      this.markUnknown(seq);
      this.onRecoveryNeeded();
      return;
    }
    this.pending.push({ seq, receiptToken });
    this.schedule();
  }

  /** The unknown area holds seqs only (tokens are dropped), at most 64 per generation. */
  private markUnknown(seq: string): void {
    this.unknownSeqs.add(seq);
    if (this.unknownSeqs.size > MAX_PENDING_PROOFS) this.unknownSeqs.delete(this.unknownSeqs.values().next().value!);
  }

  private remember(seq: string): void {
    this.recent.push(seq);
    this.recentSet.add(seq);
    if (this.recent.length > RECENT_SEQS) this.recentSet.delete(this.recent.shift()!);
  }

  private schedule(): void {
    if (this.flushQueued) return;
    this.flushQueued = true;
    queueMicrotask(() => { this.flushQueued = false; this.flush(); });
  }

  private flush(): void {
    if (this.closed || this.inFlight !== null || this.pending.length === 0) return;
    this.pending.sort((a, b) => decimalCompare(a.seq, b.seq));
    let take = Math.min(CHANNEL_ACK_MAX_PAIRS, this.pending.length);
    let request: ChannelAckRequest | null = null;
    while (take > 0 && request === null) {
      try { request = channelAckRequest(this.viewEpoch, this.viewEpoch, this.pending.slice(0, take)); } catch { take--; }
    }
    if (request === null) {
      // Cannot happen with well-formed proofs; never send a bad batch.
      for (const proof of this.pending.splice(0)) this.markUnknown(proof.seq);
      this.onRecoveryNeeded();
      return;
    }
    this.pending.splice(0, take);
    const batch = request;
    this.inFlight = batch;
    void callWithTimeout(this.clock, () => this.transport.invoke("rf_channel_ack", batch)).then(result => {
      if (this.closed || this.inFlight !== batch) return;
      this.inFlight = null;
      let acknowledged: boolean | null = null;
      if (result.kind === "ok") {
        try { acknowledged = decodeChannelAckReply(result.value).acknowledged; } catch { acknowledged = null; }
      }
      if (acknowledged !== true) {
        // false: nothing was reclaimed. null: unknown. Either way the batch is closed for good.
        for (const proof of batch.receipts) this.markUnknown(proof.seq);
        this.onRecoveryNeeded();
      }
      this.flush();
    });
  }
}
