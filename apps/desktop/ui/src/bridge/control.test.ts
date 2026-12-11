import { describe, expect, it } from "vitest";
import { FakeClock, FakeTransport, flush } from "@/test/fakes";
import {
  CHANNEL_ACK_MAX_PAIRS, ControlRequestError, MAX_PENDING_PROOFS, ReceiptSender, channelAckRequest, resyncRequest,
} from "./control";
import { commandBody } from "./raw";

const U64_MAX = "18446744073709551615";
const token = (i: number) => i.toString(16).padStart(32, "0");
const pairs = (n: number, seq = (i: number) => String(i + 1)) =>
  Array.from({ length: n }, (_, i) => ({ seq: seq(i), receiptToken: token(i + 1) }));

describe("rf_ui_resync / rf_channel_ack requests (contract v3.1 lines 82-83, 100)", () => {
  it("resync is exactly {viewEpoch, attachGeneration} with equal values", () => {
    expect(resyncRequest("4", "4")).toEqual({ viewEpoch: "4", attachGeneration: "4" });
    expect(Object.isFrozen(resyncRequest("4", "4"))).toBe(true);
    expect(() => resyncRequest("4", "5")).toThrow(ControlRequestError);
    expect(() => resyncRequest("04", "04")).toThrow(ControlRequestError);
  });
  it("channel ack carries 1..32 pairs and no context or clientActionId", () => {
    const request = channelAckRequest("1", "1", pairs(1));
    expect(Object.keys(request).sort()).toEqual(["attachGeneration", "receipts", "viewEpoch"]);
    expect(channelAckRequest("1", "1", pairs(CHANNEL_ACK_MAX_PAIRS)).receipts).toHaveLength(32);
    expect(() => channelAckRequest("1", "1", [])).toThrow(ControlRequestError);
    expect(() => channelAckRequest("1", "1", pairs(33))).toThrow(ControlRequestError);
  });
  it("refuses a repeated seq or token, and malformed pairs", () => {
    expect(() => channelAckRequest("1", "1", [...pairs(1), { seq: "1", receiptToken: token(9) }])).toThrow(ControlRequestError);
    expect(() => channelAckRequest("1", "1", [...pairs(1), { seq: "2", receiptToken: token(1) }])).toThrow(ControlRequestError);
    expect(() => channelAckRequest("1", "1", [{ seq: "1", receiptToken: token(1).toUpperCase().replace(/0/g, "A") }]))
      .toThrow(ControlRequestError);
    expect(() => channelAckRequest("1", "1", [{ seq: "x", receiptToken: token(1) }])).toThrow(ControlRequestError);
    expect(() => channelAckRequest("1", "2", pairs(1))).toThrow(ControlRequestError);
  });
  it("the largest 32-pair body (20-digit numbers) fits in 4096 raw bytes; one byte more does not", () => {
    const big = channelAckRequest(U64_MAX, U64_MAX, pairs(32, i => (BigInt(U64_MAX) - BigInt(i)).toString()));
    const bytes = commandBody("rf_channel_ack", big).byteLength;
    expect(bytes).toBeLessThan(4096);
    expect(bytes).toBe(2695);
    expect(() => commandBody("rf_channel_ack", { ...big, pad: "x".repeat(4096 - bytes - 9 + 1) })).toThrow();
    expect(commandBody("rf_channel_ack", { ...big, pad: "x".repeat(4096 - bytes - 9) }).byteLength).toBe(4096);
  });
  it("a built batch is frozen", () => {
    const request = channelAckRequest("1", "1", pairs(2));
    expect(Object.isFrozen(request) && Object.isFrozen(request.receipts) && Object.isFrozen(request.receipts[0])).toBe(true);
  });
});

function sender() {
  const transport = new FakeTransport();
  const clock = new FakeClock();
  let recoveries = 0;
  const s = new ReceiptSender(transport, clock, "1", () => { recoveries++; });
  return { transport, clock, s, recoveries: () => recoveries };
}

describe("receipt sender (contract v3.2 M1)", () => {
  it("sends individual {seq, receiptToken} pairs sorted by seq, at most 32 per batch", async () => {
    const { transport, s } = sender();
    for (let i = 40; i >= 1; i--) s.enqueue(String(i), token(i));
    await flush();
    const acks = transport.commands("rf_channel_ack");
    expect(acks).toHaveLength(1);
    expect(acks[0]!.request.receipts).toHaveLength(32);
    expect(acks[0]!.request.receipts[0]).toEqual({ seq: "1", receiptToken: token(1) });
    expect(acks[0]!.request.receipts.map((r: { seq: string }) => r.seq))
      .toEqual(Array.from({ length: 32 }, (_, i) => String(i + 1)));
  });
  it("keeps one batch in flight; the next goes only after the answer", async () => {
    const { transport, s } = sender();
    for (let i = 1; i <= 40; i++) s.enqueue(String(i), token(i));
    await flush();
    s.enqueue("41", token(41));
    await flush();
    expect(transport.commands("rf_channel_ack")).toHaveLength(1);
    transport.last("rf_channel_ack").reply.resolve({ acknowledged: true, code: null });
    await flush();
    const acks = transport.commands("rf_channel_ack");
    expect(acks).toHaveLength(2);
    expect(acks[1]!.request.receipts.map((r: { seq: string }) => r.seq)).toEqual(["33", "34", "35", "36", "37", "38", "39", "40", "41"]);
  });
  it("an unknown batch (timeout) is never resent nor mixed with new proofs, and asks for recovery", async () => {
    const { transport, clock, s, recoveries } = sender();
    s.enqueue("1", token(1));
    s.enqueue("2", token(2));
    await flush();
    s.enqueue("3", token(3));
    clock.advance(5000);
    await flush();
    expect(recoveries()).toBe(1);
    const acks = transport.commands("rf_channel_ack");
    expect(acks).toHaveLength(2);
    expect(acks[1]!.request.receipts).toEqual([{ seq: "3", receiptToken: token(3) }]);
    // A repeat observation of an unknown proof is not re-enqueued.
    s.enqueue("1", token(1));
    acks[1]!.reply.resolve({ acknowledged: true, code: null });
    await flush();
    expect(transport.commands("rf_channel_ack")).toHaveLength(2);
    expect(s.stats()).toEqual({ pending: 0, inFlight: 0, unknown: 2 });
  });
  it("false, an IPC error and every reply outside the closed set close the batch without resending", async () => {
    const replies: [string, unknown][] = [
      ["false", { acknowledged: false, code: "invalidRequest" }],
      ["staleTarget", { acknowledged: false, code: "staleTarget" }],
      ["true+code", { acknowledged: true, code: "staleView" }],
      ["false+null", { acknowledged: false, code: null }],
      ["extra", { acknowledged: true, code: null, extra: 1 }],
      ["error", new Error("ipc")],
    ];
    for (const [label, reply] of replies) {
      const { transport, s, recoveries } = sender();
      s.enqueue("1", token(1));
      await flush();
      const call = transport.last("rf_channel_ack");
      if (reply instanceof Error) call.reply.reject(reply); else call.reply.resolve(reply);
      await flush();
      expect(recoveries(), label).toBe(1);
      s.enqueue("1", token(1));
      await flush();
      expect(transport.commands("rf_channel_ack"), label).toHaveLength(1);
      expect(s.stats(), label).toEqual({ pending: 0, inFlight: 0, unknown: 1 });
    }
  });
  it("true forgets the batch and asks for nothing", async () => {
    const { transport, s, recoveries } = sender();
    s.enqueue("1", token(1));
    await flush();
    transport.last("rf_channel_ack").reply.resolve({ acknowledged: true, code: null });
    await flush();
    expect(recoveries()).toBe(0);
    expect(s.stats()).toEqual({ pending: 0, inFlight: 0, unknown: 0 });
  });
  it("a duplicate observation is enqueued once", async () => {
    const { transport, s } = sender();
    s.enqueue("1", token(1));
    s.enqueue("1", token(1));
    await flush();
    expect(transport.last("rf_channel_ack").request.receipts).toHaveLength(1);
  });
  it("holds at most 64 pending proofs; more asks for recovery instead of growing", async () => {
    const { transport, s, recoveries } = sender();
    for (let i = 1; i <= 32; i++) s.enqueue(String(i), token(i));
    await flush();
    for (let i = 33; i <= 33 + MAX_PENDING_PROOFS; i++) s.enqueue(String(i), token(i));
    expect(s.stats().pending).toBe(MAX_PENDING_PROOFS);
    expect(recoveries()).toBe(1);
    expect(transport.commands("rf_channel_ack")).toHaveLength(1);
  });
  it("close() drops everything and ignores the old generation's reply", async () => {
    const { transport, s, recoveries } = sender();
    s.enqueue("1", token(1));
    await flush();
    s.enqueue("2", token(2));
    s.close();
    transport.last("rf_channel_ack").reply.resolve({ acknowledged: false, code: "staleView" });
    await flush();
    s.enqueue("3", token(3));
    await flush();
    expect(recoveries()).toBe(0);
    expect(transport.commands("rf_channel_ack")).toHaveLength(1);
    expect(s.stats()).toEqual({ pending: 0, inFlight: 0, unknown: 0 });
  });
  it("never puts a token into stats", async () => {
    const { s } = sender();
    s.enqueue("1", token(7));
    expect(JSON.stringify(s.stats())).not.toContain(token(7));
  });
});
