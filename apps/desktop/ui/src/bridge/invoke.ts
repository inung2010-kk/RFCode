// One IPC call with the ADR 5000 ms limit. A reply at or after the limit is a timeout and is discarded.
export const IPC_TIMEOUT_MS = 5000;

export interface Clock {
  now(): number;
  setTimeout(fn: () => void, ms: number): unknown;
  clearTimeout(handle: unknown): void;
}

export const systemClock: Clock = {
  now: () => performance.now(),
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: handle => globalThis.clearTimeout(handle as ReturnType<typeof setTimeout>),
};

export type CallResult = { kind: "ok"; value: unknown } | { kind: "timeout" } | { kind: "error" };

export function callWithTimeout(clock: Clock, call: () => Promise<unknown>): Promise<CallResult> {
  return new Promise(resolve => {
    const started = clock.now();
    let done = false;
    const finish = (result: CallResult) => {
      if (done) return;
      done = true;
      clock.clearTimeout(timer);
      resolve(result);
    };
    const timer = clock.setTimeout(() => finish({ kind: "timeout" }), IPC_TIMEOUT_MS);
    let pending: Promise<unknown>;
    try {
      pending = call();
    } catch {
      finish({ kind: "error" });
      return;
    }
    pending.then(
      value => finish(clock.now() - started >= IPC_TIMEOUT_MS ? { kind: "timeout" } : { kind: "ok", value }),
      () => finish(clock.now() - started >= IPC_TIMEOUT_MS ? { kind: "timeout" } : { kind: "error" }),
    );
  });
}
