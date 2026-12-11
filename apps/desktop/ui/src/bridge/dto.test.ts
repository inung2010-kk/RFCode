import { describe, expect, it } from "vitest";
import { channelMsg, control, envelope, snapshot, tokenFor } from "@/test/fakes";
import { decimalCompare, decimalNext, isDecimal } from "./decimal";
import {
  DecodeError, MAX_CONVERSATIONS, decodeAckReceipt, decodeChannelAckReply, decodeChannelMessage, decodeControlReply,
  decodeDisplayText, decodeEnvelope, decodeReceipt, decodeSettled, decodeSnapshot,
} from "./dto";

describe("canonical u64 decimals", () => {
  it("accepts only canonical decimals up to u64::MAX", () => {
    expect(isDecimal("0")).toBe(true);
    expect(isDecimal("18446744073709551615")).toBe(true);
    for (const bad of ["18446744073709551616", "01", "-1", "1.0", "", " 1", "1e3", 1, null]) {
      expect(isDecimal(bad), String(bad)).toBe(false);
    }
  });
  it("steps and compares beyond 2^53 without Number", () => {
    expect(decimalNext("9007199254740993")).toBe("9007199254740994");
    expect(decimalNext("18446744073709551615")).toBeNull();
    expect(decimalCompare("9007199254740993", "9007199254740992")).toBe(1);
    expect(decimalCompare("10", "9")).toBe(1);
    expect(decimalCompare("9", "10")).toBe(-1);
    expect(decimalCompare("5", "5")).toBe(0);
  });
});

describe("strict decoders", () => {
  it("decodes a contract v1 snapshot and keeps items optional", () => {
    const value = snapshot();
    expect(decodeSnapshot(value)).toEqual(value);
    expect("items" in decodeSnapshot(value)).toBe(false);
  });
  it("rejects unknown and missing fields", () => {
    expect(() => decodeSnapshot({ ...snapshot(), model: "x" })).toThrow(DecodeError);
    const { revision: _r, ...missing } = snapshot();
    expect(() => decodeSnapshot(missing)).toThrow(DecodeError);
  });
  it("rejects number-typed integers", () => {
    expect(() => decodeSnapshot({ ...snapshot(), revision: 7 })).toThrow(DecodeError);
    expect(() => decodeSnapshot({ ...snapshot(), nextActionNumber: "007" })).toThrow(DecodeError);
  });
  it("keeps protected text without content", () => {
    expect(decodeDisplayText({ kind: "protected" })).toEqual({ kind: "protected" });
    expect(() => decodeDisplayText({ kind: "protected", text: "secret" })).toThrow(DecodeError);
  });
  it("checks request previews and rejected actions", () => {
    const request = { handle: "r1", revision: "3", protected: true as const, questionCount: 0, answerWindowSeconds: 60 as const };
    expect(decodeSnapshot(snapshot({ requests: [request] })).requests[0]).toEqual(request);
    expect(() => decodeSnapshot({ ...snapshot(), requests: [{ ...request, answerWindowSeconds: 30 }] })).toThrow();
    expect(() => decodeSnapshot({ ...snapshot(), rejectedActions: [{ clientActionId: "ns.1", notExecuted: false }] }))
      .toThrow();
  });
  it("requires failureCode only for failed outcomes", () => {
    const base = { opId: "o1", kind: "projectChoose", ackToken: "t1" };
    expect(decodeSettled({ ...base, outcome: "completed", failureCode: null }).outcome).toBe("completed");
    expect(() => decodeSettled({ ...base, outcome: "failed", failureCode: null })).toThrow();
    expect(() => decodeSettled({ ...base, outcome: "completed", failureCode: "operationFailed" })).toThrow();
    expect(() => decodeSettled({ ...base, outcome: "completed", failureCode: null, ackToken: "x".repeat(33) }))
      .toThrow();
  });
  it("decodes receipts", () => {
    expect(decodeReceipt({ accepted: true, opId: "o1" })).toEqual({ accepted: true, opId: "o1" });
    expect(decodeReceipt({ accepted: false, code: "staleTarget" })).toEqual({ accepted: false, code: "staleTarget" });
    expect(() => decodeReceipt({ accepted: false, code: "other" })).toThrow();
    expect(() => decodeReceipt({ accepted: true, opId: "o1", code: "busy" })).toThrow();
    expect(decodeAckReceipt({ acknowledged: true, code: null })).toEqual({ acknowledged: true, code: null });
  });
  it("decodes envelopes and maps domain events to a resync marker", () => {
    const snap = decodeEnvelope(envelope("1", "0", { type: "snapshot", snapshot: snapshot() }));
    expect(snap.event.type).toBe("snapshot");
    expect(decodeEnvelope(envelope("1", "1", { type: "messageDelta" })).event)
      .toEqual({ type: "domain", name: "messageDelta" });
    expect(() => decodeEnvelope(envelope("1", "1", { type: "brandNew" }))).toThrow();
    expect(() => decodeEnvelope({ ...envelope("1", "1", { type: "messageDelta" }), uiProtocolVersion: 2 })).toThrow();
  });
  it("decodes provisional items and turns other kinds into unknown", () => {
    const items = [
      { type: "commandExecution", handle: "i1", command: { kind: "text", text: "ls" }, status: "completed",
        exitCode: "0", output: null },
      { type: "webSearch", handle: "i2" },
    ];
    const decoded = decodeSnapshot({ ...snapshot(), items });
    expect(decoded.items?.[1]).toEqual({ type: "unknown", handle: "i2" });
    expect(() => decodeSnapshot({ ...snapshot(), items: [{ type: "webSearch", handle: "i2", query: "x" }] })).toThrow();
  });
});

describe("contract v3.1 envelope", () => {
  const event = { type: "messageDelta" };
  it("requires attachGeneration = viewEpoch and seq = sequence, as the same strings", () => {
    const decoded = decodeEnvelope(envelope("3", "9", event));
    expect([decoded.attachGeneration, decoded.viewEpoch, decoded.seq, decoded.sequence]).toEqual(["3", "3", "9", "9"]);
    expect(() => decodeEnvelope({ ...envelope("3", "9", event), attachGeneration: "4" })).toThrow(DecodeError);
    expect(() => decodeEnvelope({ ...envelope("3", "9", event), seq: "8" })).toThrow(DecodeError);
    expect(() => decodeEnvelope({ ...envelope("3", "9", event), seq: "09" })).toThrow(DecodeError);
    expect(() => decodeEnvelope({ ...envelope("3", "9", event), attachGeneration: 3 })).toThrow(DecodeError);
    for (const key of ["attachGeneration", "seq", "channelState"]) {
      const partial: Record<string, unknown> = { ...envelope("3", "9", event) };
      delete partial[key];
      expect(() => decodeEnvelope(partial), key).toThrow(DecodeError);
    }
  });
  it("accepts only ok, saturated and replaceRequired", () => {
    for (const state of ["ok", "saturated", "replaceRequired"] as const) {
      expect(decodeEnvelope(envelope("1", "1", event, state)).channelState).toBe(state);
    }
    expect(() => decodeEnvelope({ ...envelope("1", "1", event), channelState: "full" })).toThrow(DecodeError);
  });
  it("an invoke Envelope never carries a receiptToken; a channel message always does", () => {
    expect(() => decodeEnvelope(channelMsg("1", "1", event))).toThrow(DecodeError);
    expect(() => decodeChannelMessage(envelope("1", "1", event))).toThrow(DecodeError);
    const message = decodeChannelMessage(channelMsg("1", "1", event));
    expect(message.receiptToken).toBe(tokenFor("1", "1"));
    expect(message.envelope).not.toHaveProperty("receiptToken");
  });
  it("accepts only 32 lowercase hex tokens and never echoes one in an error", () => {
    const secret = "0123456789abcdef0123456789abcdef";
    expect(decodeChannelMessage({ ...channelMsg("1", "1", event), receiptToken: secret }).receiptToken).toBe(secret);
    for (const bad of [secret.toUpperCase(), secret.slice(1), secret + "0", "g" + secret.slice(1), 1, null]) {
      expect(() => decodeChannelMessage({ ...channelMsg("1", "1", event), receiptToken: bad })).toThrow(DecodeError);
    }
    const errors: string[] = [];
    for (const bad of [{ ...channelMsg("1", "1", event), receiptToken: secret, seq: "2" },
      { ...channelMsg("1", "1", event), receiptToken: secret.toUpperCase() },
      { ...channelMsg("1", "1", event), receiptToken: secret, extra: secret }]) {
      try { decodeChannelMessage(bad); } catch (error) { errors.push(String(error)); }
    }
    expect(errors).toHaveLength(3);
    for (const text of errors) expect(text.toLowerCase()).not.toContain(secret);
  });
});

describe("contract v3.1 ControlReply and v3.2 L1 channel ack reply", () => {
  it("decodes a ControlReply with or without an Envelope", () => {
    const ok = decodeControlReply(control(envelope("1", "0", { type: "snapshot", snapshot: snapshot() })));
    expect(ok.envelope?.event.type).toBe("snapshot");
    expect(decodeControlReply(control(null, { channelState: "replaceRequired", markerState: "recoveryNeeded" })))
      .toEqual({ channelState: "replaceRequired", markerState: "recoveryNeeded", envelope: null, code: null, retryAfterMs: null });
    expect(decodeControlReply(control(null, { code: "rateLimited", retryAfterMs: "250" })).retryAfterMs).toBe("250");
  });
  it("rejects a ControlReply out of shape, and a token inside one", () => {
    expect(() => decodeControlReply({ ...control(null), extra: 1 })).toThrow(DecodeError);
    expect(() => decodeControlReply(control(null, { markerState: "sent" }))).toThrow(DecodeError);
    expect(() => decodeControlReply(control(null, { code: "nope" }))).toThrow(DecodeError);
    expect(() => decodeControlReply(control(null, { retryAfterMs: "-1" }))).toThrow(DecodeError);
    expect(() => decodeControlReply(control(channelMsg("1", "0", { type: "snapshot", snapshot: snapshot() }))))
      .toThrow(DecodeError);
    const partial: Record<string, unknown> = control(null);
    delete partial.markerState;
    expect(() => decodeControlReply(partial)).toThrow(DecodeError);
  });
  it("accepts exactly {true,null} and {false, invalidRequest|staleView|unavailable}", () => {
    expect(decodeChannelAckReply({ acknowledged: true, code: null })).toEqual({ acknowledged: true, code: null });
    for (const code of ["invalidRequest", "staleView", "unavailable"]) {
      expect(decodeChannelAckReply({ acknowledged: false, code })).toEqual({ acknowledged: false, code });
    }
    for (const bad of [{ acknowledged: true, code: "staleView" }, { acknowledged: false, code: null },
      { acknowledged: false, code: "staleTarget" }, { acknowledged: false, code: "busy" },
      { acknowledged: "true", code: null }, { acknowledged: true }, { acknowledged: true, code: null, extra: 1 },
      null, [], "ok"]) {
      expect(() => decodeChannelAckReply(bad), JSON.stringify(bad)).toThrow(DecodeError);
    }
  });
});

describe("contract v3 display boundaries", () => {
  const mcp = (server: unknown, tool: unknown = { kind: "text", text: "search" }) => decodeSnapshot({ ...snapshot(),
    items: [{ type: "mcpToolCall", handle: "i1", server, tool, status: "completed", error: null }] });
  it("MCP server and tool are DisplayText of at most 256 UTF-8 bytes", () => {
    expect(mcp({ kind: "text", text: "a".repeat(256) }).items?.[0]).toMatchObject({ server: { kind: "text" } });
    expect(mcp({ kind: "protected" }).items?.[0]).toMatchObject({ server: { kind: "protected" } });
    expect(() => mcp({ kind: "text", text: "a".repeat(257) })).toThrow(DecodeError);
    // 86 Hangul syllables are 86 characters but 258 UTF-8 bytes.
    expect(() => mcp({ kind: "text", text: "가".repeat(86) })).toThrow(DecodeError);
    expect(mcp({ kind: "text", text: "가".repeat(85) }).items).toHaveLength(1);
    expect(() => mcp({ kind: "text", text: "docs" }, { kind: "text", text: "b".repeat(257) })).toThrow(DecodeError);
    expect(() => mcp("docs")).toThrow(DecodeError);
  });
  it("conversations is the full list: at most 200, each handle once", () => {
    const list = (n: number) => Array.from({ length: n }, (_, i) =>
      ({ handle: `c${i}`, title: { kind: "text", text: "t" }, updatedMs: "1" }));
    expect(decodeSnapshot({ ...snapshot(), conversations: list(MAX_CONVERSATIONS) }).conversations).toHaveLength(200);
    expect(() => decodeSnapshot({ ...snapshot(), conversations: list(201) })).toThrow(DecodeError);
    const dup = [...list(2), { handle: "c0", title: { kind: "text", text: "again" }, updatedMs: "2" }];
    expect(() => decodeSnapshot({ ...snapshot(), conversations: dup })).toThrow(DecodeError);
  });
});
