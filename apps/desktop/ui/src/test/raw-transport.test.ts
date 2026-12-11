import { readFileSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { MAX_RAW_BYTES as BRIDGE_MAX, RawBodyError, attachBody, encodeRaw } from "@/bridge/raw";
import { CHANNEL_FETCH, MAX_RAW_BYTES as HOOK_MAX, isRawBody, rfIsolationHook } from "@/isolation/isolation-hook.js";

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

describe("raw bridge bodies", () => {
  beforeEach(() => invokeMock.mockClear());
  it("commands send one Uint8Array of the typed request's JSON, never a JSON object", async () => {
    const { tauriTransport } = await import("@/bridge/tauri");
    const request = { context: { viewEpoch: "1", clientActionId: "ns.1", targetHandle: "c1", revision: "7" }, text: "héllo 🙂" };
    await tauriTransport.invoke("rf_prompt_submit", request);
    const [command, body, options] = invokeMock.mock.calls[0]!;
    expect(command).toBe("rf_prompt_submit");
    expect(isBytes(body)).toBe(true);
    expect(JSON.parse(text(body))).toEqual(request);
    expect(options).toBeUndefined();
  });
  it("attach sends {request, channel:'__CHANNEL__:id'} as bytes", async () => {
    const { tauriTransport } = await import("@/bridge/tauri");
    await tauriTransport.attach({ protocolVersion: 1 }, () => {});
    const [command, body] = invokeMock.mock.calls[0]!;
    expect(command).toBe("rf_ui_attach");
    expect(text(body)).toBe('{"request":{"protocolVersion":1},"channel":"__CHANNEL__:7"}');
  });
  it("rejects an over-limit body before invoke", async () => {
    const { tauriTransport } = await import("@/bridge/tauri");
    expect(() => tauriTransport.invoke("rf_prompt_submit", { text: "x".repeat(BRIDGE_MAX) })).toThrow(RawBodyError);
    expect(invokeMock).not.toHaveBeenCalled();
  });
  it("encodes lone surrogates as escapes, so the bytes stay valid UTF-8", () => {
    expect(isRawBody(encodeRaw({ t: "a\ud800b" }))).toBe(true);
    expect(encodeRaw({ a: 1 }).byteLength).toBe(7);
    expect(() => encodeRaw(undefined)).toThrow(RawBodyError);
    expect(text(attachBody({ protocolVersion: 1 }, "__CHANNEL__:1"))).toContain('"channel":"__CHANNEL__:1"');
  });
  it("the bridge and the isolation hook share one byte limit", () => {
    expect(HOOK_MAX).toBe(BRIDGE_MAX);
    expect(encodeRaw({ t: "x".repeat(BRIDGE_MAX - 8) }).byteLength).toBe(BRIDGE_MAX);
    expect(() => encodeRaw({ t: "x".repeat(BRIDGE_MAX - 7) })).toThrow(RawBodyError);
  });
});

const message = (overrides: Record<string, unknown> = {}) =>
  ({ cmd: "rf_prompt_submit", callback: 1, error: 2, payload: encodeRaw({ a: 1 }), options: undefined, ...overrides });

describe("isolation hook", () => {
  it("passes a raw UTF-8 body for an rf_ command unchanged", () => {
    const m = message();
    expect(rfIsolationHook(m)).toBe(m);
    expect(rfIsolationHook(message({ cmd: "rf_ui_attach" }))).toBeTruthy();
  });
  it("rejects JSON-object, array, empty, invalid UTF-8, BOM and over-limit bodies", () => {
    for (const payload of [{ a: 1 }, [1, 2], null, "text", new Uint8Array(0), new Uint8Array([0xc3, 0x28]),
      new Uint8Array([0xef, 0xbb, 0xbf, 0x7b, 0x7d]), new Uint8Array(HOOK_MAX + 1).fill(0x20), new Uint16Array([1]),
      new Uint8Array([0x7b]).buffer]) {
      expect(() => rfIsolationHook(message({ payload })), String(payload)).toThrow();
    }
    expect(rfIsolationHook(message({ payload: new Uint8Array(HOOK_MAX).fill(0x20) }))).toBeTruthy();
  });
  it("rejects other commands and options on rf_ commands", () => {
    for (const cmd of ["plugin:fs|read", "rf_", "RF_PROMPT_SUBMIT", "rf_prompt_submit;x", 42]) {
      expect(() => rfIsolationHook(message({ cmd })), String(cmd)).toThrow();
    }
    expect(() => rfIsolationHook(message({ options: { headers: {} } }))).toThrow();
    expect(() => rfIsolationHook(null)).toThrow();
  });
  it("allows only Tauri's exact channel fetch, needed for channel messages of 8192+ bytes", () => {
    const fetch = (options: unknown, payload: unknown = null) => ({ cmd: CHANNEL_FETCH, callback: 1, error: 2, payload, options });
    expect(rfIsolationHook(fetch({ headers: { "Tauri-Channel-Id": "12" } }))).toBeTruthy();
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
