import { readFileSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { RAW_LIMITS as BRIDGE_LIMITS, RawBodyError, attachBody, commandBody, encodeRaw, rawLimit } from "@/bridge/raw";
import { CHANNEL_FETCH, RAW_LIMITS as HOOK_LIMITS, isRawBody, rfIsolationHook } from "@/isolation/isolation-hook.js";

const invokeMock = vi.fn((..._args: unknown[]) => Promise.resolve("ok"));
vi.mock("@tauri-apps/api/core", () => ({
  SERIALIZE_TO_IPC_FN: "__TAURI_TO_IPC_KEY__",
  invoke: (...args: unknown[]) => invokeMock(...args),
  Channel: class {
    onmessage: (m: unknown) => void = () => {};
    __TAURI_TO_IPC_KEY__() { return "__CHANNEL__:7"; }
  },
}));

const text = (bytes: unknown) => new TextDecoder().decode(bytes as Uint8Array);
const isBytes = (value: unknown) => Object.prototype.toString.call(value) === "[object Uint8Array]";

// FORGE UI contract v2 lines 13-15 and 65-69; v3.1 lines 82-83 (19 commands).
const CONTRACT_LIMITS = {
  rf_ui_attach: 4096, rf_ui_resync: 4096, rf_channel_ack: 4096, rf_conversation_page: 4096, rf_prompt_submit: 262144, rf_operation_ack: 24576,
  rf_conversation_create: 8192, rf_conversation_select: 8192, rf_conversation_rename: 8192,
  rf_conversation_delete: 8192, rf_project_choose: 8192, rf_connection_check: 8192,
  rf_connection_disconnect: 8192, rf_turn_stop: 8192, rf_consent_review: 8192, rf_approval_review: 8192,
  rf_request_dismiss: 8192, rf_link_open: 8192, rf_preferences_update: 8192,
};
const COMMANDS = Object.keys(CONTRACT_LIMITS).filter(c => c !== "rf_ui_attach");
// '{"request":{"t":""}}' is 20 bytes, so t of (limit - 20) ASCII chars makes a body of exactly limit bytes.
const sized = (limit: number) => ({ t: "x".repeat(limit - 20) });
const ATTACH_TOKEN = (bytes: number) => "__CHANNEL__:" + "1".repeat(bytes - '{"request":{"protocolVersion":1},"channel":"__CHANNEL__:"}'.length);

describe("raw bridge bodies", () => {
  beforeEach(() => invokeMock.mockClear());
  it("commands send one Uint8Array of {request} JSON, never a JSON object", async () => {
    const { tauriTransport } = await import("@/bridge/tauri");
    const request = { context: { viewEpoch: "1", clientActionId: "ns.1", targetHandle: "c1", revision: "7" }, text: "héllo 🙂" };
    await tauriTransport.invoke("rf_prompt_submit", request);
    const [command, body, options] = invokeMock.mock.calls[0]!;
    expect(command).toBe("rf_prompt_submit");
    expect(isBytes(body)).toBe(true);
    expect(JSON.parse(text(body))).toEqual({ request });
    expect(text(body).startsWith('{"request":{"context":')).toBe(true);
    expect(options).toBeUndefined();
  });
  it("registers exactly the 19 contract v3.1 commands, resync and channel ack at 4096 bytes", () => {
    expect(Object.keys(CONTRACT_LIMITS)).toHaveLength(19);
    expect(Object.keys(BRIDGE_LIMITS)).toHaveLength(19);
    for (const limits of [BRIDGE_LIMITS, HOOK_LIMITS] as Record<string, number>[]) {
      expect([limits.rf_ui_resync, limits.rf_channel_ack]).toEqual([4096, 4096]);
    }
  });
  it("resync and channel ack go as raw {request} bytes, bounded at 4096", async () => {
    const { tauriTransport } = await import("@/bridge/tauri");
    await tauriTransport.invoke("rf_ui_resync", { viewEpoch: "1", attachGeneration: "1" });
    const [command, body] = invokeMock.mock.calls[0]!;
    expect(command).toBe("rf_ui_resync");
    expect(text(body)).toBe('{"request":{"viewEpoch":"1","attachGeneration":"1"}}');
    expect(() => tauriTransport.invoke("rf_channel_ack", sized(4097))).toThrow(RawBodyError);
    expect(isBytes(commandBody("rf_channel_ack", sized(4096)))).toBe(true);
  });
  it("attach sends {request, channel:'__CHANNEL__:id'} as bytes", async () => {
    const { tauriTransport } = await import("@/bridge/tauri");
    await tauriTransport.attach({ protocolVersion: 1 }, () => {});
    const [command, body] = invokeMock.mock.calls[0]!;
    expect(command).toBe("rf_ui_attach");
    expect(text(body)).toBe('{"request":{"protocolVersion":1},"channel":"__CHANNEL__:7"}');
    expect(() => commandBody("rf_ui_attach", { protocolVersion: 1 })).toThrow(RawBodyError);
  });
  it("rejects an over-limit body and an unregistered command before invoke", async () => {
    const { tauriTransport } = await import("@/bridge/tauri");
    expect(() => tauriTransport.invoke("rf_prompt_submit", sized(262145))).toThrow(RawBodyError);
    expect(() => tauriTransport.invoke("rf_turn_stop", sized(8193))).toThrow(RawBodyError);
    for (const cmd of ["rf_unknown_thing", "toString", "__proto__", "hasOwnProperty", "plugin:fs|read"]) {
      expect(() => tauriTransport.invoke(cmd, {}), cmd).toThrow(RawBodyError);
    }
    expect(invokeMock).not.toHaveBeenCalled();
  });
  it("encodes lone surrogates as escapes, so the bytes stay valid UTF-8", () => {
    expect(isRawBody(encodeRaw({ t: "a\ud800b" }, 64), 64)).toBe(true);
    expect(encodeRaw({ a: 1 }, 7).byteLength).toBe(7);
    expect(() => encodeRaw({ a: 1 }, 6)).toThrow(RawBodyError);
    expect(() => encodeRaw(undefined, 64)).toThrow(RawBodyError);
    expect(text(attachBody({ protocolVersion: 1 }, "__CHANNEL__:1"))).toContain('"channel":"__CHANNEL__:1"');
  });
  it("the bridge and the isolation hook share the contract v2 byte-limit table", () => {
    expect(HOOK_LIMITS).toEqual(CONTRACT_LIMITS);
    expect(BRIDGE_LIMITS).toEqual(CONTRACT_LIMITS);
    expect(Object.isFrozen(HOOK_LIMITS) && Object.isFrozen(BRIDGE_LIMITS)).toBe(true);
    expect(() => rawLimit("constructor")).toThrow(RawBodyError);
  });
  it("every command passes at exactly its limit and fails one byte over, in bridge and hook alike", () => {
    for (const cmd of COMMANDS) {
      const limit = CONTRACT_LIMITS[cmd as keyof typeof CONTRACT_LIMITS];
      const body = commandBody(cmd, sized(limit));
      expect(body.byteLength, cmd).toBe(limit);
      expect(rfIsolationHook(message({ cmd, payload: body })), cmd).toBeTruthy();
      expect(() => commandBody(cmd, sized(limit + 1)), cmd).toThrow(RawBodyError);
      expect(() => rfIsolationHook(message({ cmd, payload: encodeRaw({ request: sized(limit + 1) }, limit + 1) })), cmd).toThrow();
    }
    const attach = attachBody({ protocolVersion: 1 }, ATTACH_TOKEN(4096));
    expect(attach.byteLength).toBe(4096);
    expect(rfIsolationHook(message({ cmd: "rf_ui_attach", payload: attach }))).toBeTruthy();
    expect(() => attachBody({ protocolVersion: 1 }, ATTACH_TOKEN(4097))).toThrow(RawBodyError);
  });
});

const message = (overrides: Record<string, unknown> = {}) =>
  ({ cmd: "rf_prompt_submit", callback: 1, error: 2, payload: encodeRaw({ request: { a: 1 } }, 64), options: undefined, ...overrides });

describe("isolation hook", () => {
  it("passes a raw UTF-8 body for an rf_ command unchanged", () => {
    const m = message();
    expect(rfIsolationHook(m)).toBe(m);
    expect(rfIsolationHook(message({ cmd: "rf_ui_attach" }))).toBeTruthy();
  });
  it("rejects JSON-object, array, empty, invalid UTF-8, BOM and over-limit bodies", () => {
    const max = HOOK_LIMITS.rf_prompt_submit!;
    for (const payload of [{ a: 1 }, [1, 2], null, "text", new Uint8Array(0), new Uint8Array([0xc3, 0x28]),
      new Uint8Array([0xef, 0xbb, 0xbf, 0x7b, 0x7d]), new Uint8Array(max + 1).fill(0x20), new Uint16Array([1]),
      new Uint8Array([0x7b]).buffer]) {
      expect(() => rfIsolationHook(message({ payload })), String(payload)).toThrow();
    }
    expect(rfIsolationHook(message({ payload: new Uint8Array(max).fill(0x20) }))).toBeTruthy();
    expect(() => rfIsolationHook(message({ cmd: "rf_turn_stop", payload: new Uint8Array(8193).fill(0x20) }))).toThrow();
  });
  it("rejects other commands and options on rf_ commands", () => {
    for (const cmd of ["plugin:fs|read", "rf_", "RF_PROMPT_SUBMIT", "rf_prompt_submit;x", "rf_unknown_thing", "toString", "__proto__", "constructor", 42]) {
      expect(() => rfIsolationHook(message({ cmd })), String(cmd)).toThrow();
    }
    expect(() => rfIsolationHook(message({ options: { headers: {} } }))).toThrow();
    expect(() => rfIsolationHook(null)).toThrow();
  });
  it("allows only Tauri's exact channel fetch, needed for channel messages of 8192+ bytes", () => {
    const fetch = (options: unknown, payload: unknown = null) => ({ cmd: CHANNEL_FETCH, callback: 1, error: 2, payload, options });
    for (const id of ["0", "12", "4294967295"]) expect(rfIsolationHook(fetch({ headers: { "Tauri-Channel-Id": id } })), id).toBeTruthy();
    for (const id of ["4294967296", "9999999999", "00", "012", "-1", "+1", "1.0", " 1", "1e3", "", "12345678901"]) {
      expect(() => rfIsolationHook(fetch({ headers: { "Tauri-Channel-Id": id } })), id).toThrow();
    }
    for (const bad of [
      fetch({ headers: { "Tauri-Channel-Id": "12" } }, {}),
      fetch({ headers: { "Tauri-Channel-Id": "12", x: "1" } }),
      fetch({ headers: { "Tauri-Channel-Id": "012" } }),
      fetch({ headers: { "Tauri-Channel-Id": 12 } }),
      fetch({ headers: {} }),
      fetch({ headers: { "Tauri-Channel-Id": "1" }, extra: 1 }),
      fetch(undefined),
    ]) expect(() => rfIsolationHook(bad), JSON.stringify(bad.options)).toThrow();
  });
  it("installs itself and its page has no inline script or style", () => {
    expect((window as unknown as { __TAURI_ISOLATION_HOOK__: unknown }).__TAURI_ISOLATION_HOOK__).toBe(rfIsolationHook);
    const html = readFileSync(join(process.cwd(), "src/isolation/index.html"), "utf8");
    expect(html).toMatch(/<script type="module" src="\.\/isolation-hook\.js"><\/script>/);
    expect(html).not.toMatch(/<style|style=|<script(?![^>]*\bsrc=)/);
  });
});
