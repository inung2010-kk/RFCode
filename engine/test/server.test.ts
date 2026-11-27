import { describe, expect, test } from "bun:test";
import { ErrorCode } from "../src/protocol/jsonrpc";
import { Connection } from "../src/protocol/server";

const enc = (s: string) => new TextEncoder().encode(s);
const reply = (out: string | null) => (out === null ? null : JSON.parse(out));
const init = (id: number | string = 0, params: unknown = { protocolVersion: 1 }) =>
  enc(JSON.stringify({ jsonrpc: "2.0", id, method: "initialize", params }));

describe("Connection", () => {
  test("initialize answers with protocol v1 and agent info", async () => {
    const r = reply(await new Connection("9.9.9").handle(init()));
    expect(r).toMatchObject({ jsonrpc: "2.0", id: 0, result: { protocolVersion: 1, authMethods: [] } });
    expect(r.result.agentInfo).toEqual({ name: "rf-engine", title: "RF Code Engine", version: "9.9.9" });
  });

  test("a client asking for a newer version still gets the one we support", async () => {
    expect(reply(await new Connection("0").handle(init(1, { protocolVersion: 7 }))).result.protocolVersion).toBe(1);
  });

  test("initialize without a usable protocolVersion is refused and leaves the connection uninitialized", async () => {
    const c = new Connection("0");
    expect(reply(await c.handle(init(1, {}))).error.code).toBe(ErrorCode.InvalidParams);
    expect(reply(await c.handle(init(2, { protocolVersion: "1" }))).error.code).toBe(ErrorCode.InvalidParams);
    expect(reply(await c.handle(init(3))).result.protocolVersion).toBe(1);
  });

  test("a second initialize is refused (§3.3)", async () => {
    const c = new Connection("0");
    await c.handle(init(1));
    expect(reply(await c.handle(init(2))).error).toEqual({ code: ErrorCode.InvalidRequest, message: "Already initialized" });
  });

  test("other methods wait for initialize, then unknown ones are not found", async () => {
    const c = new Connection("0");
    c.register("session/new", () => ({ sessionId: "s" }));
    const call = async (id: number, method: string) => reply(await c.handle(enc(JSON.stringify({ jsonrpc: "2.0", id, method, params: {} }))));
    expect((await call(1, "session/new")).error.code).toBe(ErrorCode.NotInitialized);
    await c.handle(init(2));
    expect((await call(3, "session/new")).result).toEqual({ sessionId: "s" });
    expect((await call(4, "_rf/nothing")).error.code).toBe(ErrorCode.MethodNotFound);
  });

  test("notifications and stray responses get no reply", async () => {
    const c = new Connection("0");
    expect(await c.handle(enc('{"jsonrpc":"2.0","method":"session/cancel"}'))).toBeNull();
    expect(await c.handle(enc('{"jsonrpc":"2.0","id":5,"result":{}}'))).toBeNull();
  });

  test("async handlers are awaited; any handler failure is a bare internal error (LOW-2)", async () => {
    const c = new Connection("0");
    c.register("later", async () => ({ ok: true }));
    c.register("boom", () => {
      throw new Error("/Users/someone/secret path");
    });
    c.register("laterBoom", async () => Promise.reject(new Error("provider said: key sk-...")));
    await c.handle(init());
    const call = async (id: number, method: string) => reply(await c.handle(enc(JSON.stringify({ jsonrpc: "2.0", id, method }))));
    expect((await call(1, "later")).result).toEqual({ ok: true });
    const bare = { code: ErrorCode.InternalError, message: "Internal error" };
    expect((await call(2, "boom")).error).toEqual(bare);
    expect((await call(3, "laterBoom")).error).toEqual(bare);
  });
});
