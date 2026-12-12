import { describe, expect, it } from "vitest";
import { FakeClock, flush } from "@/test/fakes";
import { callWithTimeout, IPC_TIMEOUT_MS } from "./invoke";

function pending() {
  let resolve!: (value: unknown) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<unknown>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

describe("5000 ms IPC deadline", () => {
  it("is exactly 5000 ms", () => expect(IPC_TIMEOUT_MS).toBe(5000));

  it("accepts a reply at 4999 ms", async () => {
    const clock = new FakeClock();
    const call = pending();
    const result = callWithTimeout(clock, () => call.promise);
    clock.set(4999);
    call.resolve("ok");
    expect(await result).toEqual({ kind: "ok", value: "ok" });
  });

  it("treats a reply at exactly 5000 ms as a timeout", async () => {
    const clock = new FakeClock();
    const call = pending();
    const result = callWithTimeout(clock, () => call.promise);
    clock.set(5000);
    call.resolve("late");
    expect(await result).toEqual({ kind: "timeout" });
  });

  it("times out when the timer fires and discards a later reply", async () => {
    const clock = new FakeClock();
    const call = pending();
    const result = callWithTimeout(clock, () => call.promise);
    clock.advance(4999);
    await flush();
    let settled = false;
    void result.then(() => { settled = true; });
    await flush();
    expect(settled).toBe(false);
    clock.advance(2);
    call.resolve("late");
    expect(await result).toEqual({ kind: "timeout" });
  });

  it("reports a rejected invoke as an error, not a timeout", async () => {
    const clock = new FakeClock();
    const call = pending();
    const result = callWithTimeout(clock, () => call.promise);
    clock.set(10);
    call.reject(new Error("x"));
    expect(await result).toEqual({ kind: "error" });
  });

  // GUARD m3 L-1: the late-reject branch (invoke.ts, the rejection handler's time check). The
  // rejection is handled before the timer callback runs, so only the time comparison decides.
  it("reports a rejection at 4999 ms as an error", async () => {
    const clock = new FakeClock();
    const call = pending();
    const result = callWithTimeout(clock, () => call.promise);
    clock.set(4999);
    call.reject(new Error("x"));
    expect(await result).toEqual({ kind: "error" });
  });

  it("treats a rejection at exactly 5000 ms, before the timer fires, as a timeout", async () => {
    const clock = new FakeClock();
    const call = pending();
    const result = callWithTimeout(clock, () => call.promise);
    clock.set(5000);
    call.reject(new Error("late"));
    expect(await result).toEqual({ kind: "timeout" });
  });

  it("reports a synchronous throw as an error", async () => {
    const clock = new FakeClock();
    expect(await callWithTimeout(clock, () => { throw new Error("x"); })).toEqual({ kind: "error" });
  });
});
