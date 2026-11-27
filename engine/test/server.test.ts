import { describe, expect, test } from "bun:test";
import { ErrorCode } from "../src/protocol/jsonrpc";
import { Connection } from "../src/protocol/server";

const enc = (s: string) => new TextEncoder().encode(s);
const reply = (out: string | null) => (out === null ? null : JSON.parse(out));
const init = (id: number | string = 0, params: unknown = { protocolVersion: 1 }) =>
  enc(JSON.stringify({ jsonrpc: "2.0", id, method: "initialize", params }));

describe("Connection", () => {
  test("initialize answers with protocol v1 and agent info", () => {
    const r = reply(new Connection("9.9.9").handle(init()));
    expect(r).toMatchObject({ jsonrpc: "2.0", id: 0, result: { protocolVersion: 1, authMethods: [] } });
    expect(r.result.agentInfo).toEqual({ name: "rf-engine", title: "RF Code Engine", version: "9.9.9" });
  });

  test("a client asking for a newer version still gets the one we support", () => {
    expect(reply(new Connection("0").handle(init(1, { protocolVersion: 7 }))).result.protocolVersion).toBe(1);
  });

  test("initialize without a usable protocolVersion is refused and leaves the connection uninitialized", () => {
    const c = new Connection("0");
    expect(reply(c.handle(init(1, {}))).error.code).toBe(ErrorCode.InvalidParams);
    expect(reply(c.handle(init(2, { protocolVersion: "1" }))).error.code).toBe(ErrorCode.InvalidParams);
    expect(reply(c.handle(init(3))).result.protocolVersion).toBe(1);
  });

  test("a second initialize is refused (§3.3)", () => {
    const c = new Connection("0");
    c.handle(init(1));
    expect(reply(c.handle(init(2))).error).toEqual({ code: ErrorCode.InvalidRequest, message: "Already initialized" });
  });

  test("other methods wait for initialize, then unknown ones are not found", () => {
    const c = new Connection("0");
    c.register("session/new", () => ({ sessionId: "s" }));
    const call = (id: number, method: string) => reply(c.handle(enc(JSON.stringify({ jsonrpc: "2.0", id, method, params: {} }))));
    expect(call(1, "session/new").error.code).toBe(ErrorCode.NotInitialized);
    c.handle(init(2));
    expect(call(3, "session/new").result).toEqual({ sessionId: "s" });
    expect(call(4, "_rf/nothing").error.code).toBe(ErrorCode.MethodNotFound);
  });

  test("notifications and stray responses get no reply", () => {
    const c = new Connection("0");
    expect(c.handle(enc('{"jsonrpc":"2.0","method":"session/cancel"}'))).toBeNull();
    expect(c.handle(enc('{"jsonrpc":"2.0","id":5,"result":{}}'))).toBeNull();
  });

  test("a failing handler returns a bare internal error, not its message", () => {
    const c = new Connection("0");
    c.register("boom", () => {
      throw new Error("/Users/someone/secret path");
    });
    c.handle(init());
    const r = reply(c.handle(enc('{"jsonrpc":"2.0","id":9,"method":"boom"}')));
    expect(r.error).toEqual({ code: ErrorCode.InternalError, message: "Internal error" });
  });
});
