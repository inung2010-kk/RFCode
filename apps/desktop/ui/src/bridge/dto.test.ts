import { describe, expect, it } from "vitest";
import { envelope, snapshot } from "@/test/fakes";
import { decimalCompare, decimalNext, isDecimal } from "./decimal";
import {
  DecodeError, decodeAckReceipt, decodeDisplayText, decodeEnvelope, decodeReceipt, decodeSettled, decodeSnapshot,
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
