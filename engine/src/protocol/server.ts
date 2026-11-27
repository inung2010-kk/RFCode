import { initializeResult, readInitializeParams } from "./acp";
import { encodeError, encodeResult, ErrorCode, parseLine, type Id } from "./jsonrpc";

/** Handlers may be async; the reply waits for the result instead of serializing a Promise (GUARD #3 LOW-2). */
type Handler = (params: unknown) => unknown | Promise<unknown>;

/**
 * Dispatches one connection's messages: takes a line, resolves to the text to write (or nothing),
 * so the stdio loop in main.ts stays a few lines and everything here is unit-tested.
 */
export class Connection {
  private initialized = false;
  private readonly methods = new Map<string, Handler>();

  constructor(
    private readonly version: string,
    private readonly diag: (msg: string) => void = () => {},
  ) {}

  /** Later milestones register session/*, _rf/* here. Only usable after initialize. */
  register(method: string, handler: Handler): void {
    if (method === "initialize") throw new Error("initialize is built in");
    this.methods.set(method, handler);
  }

  async handle(line: Uint8Array): Promise<string | null> {
    const msg = parseLine(line);
    switch (msg.kind) {
      case "invalid":
        return encodeError(msg.id, msg.code, msg.message);
      case "response":
        // E1 sends no requests, so any response is unsolicited. Drop it; note only the shape.
        this.diag("unsolicited response ignored");
        return null;
      case "notification":
        // Notifications never get a reply (JSON-RPC 2.0 §4.1). None are handled yet.
        this.diag(`notification ignored: ${msg.method.slice(0, 64)}`);
        return null;
      case "request":
        return this.request(msg.id, msg.method, msg.params);
    }
  }

  private async request(id: Id, method: string, params: unknown): Promise<string> {
    if (method === "initialize") {
      if (this.initialized) return encodeError(id, ErrorCode.InvalidRequest, "Already initialized");
      if (!readInitializeParams(params)) return encodeError(id, ErrorCode.InvalidParams, "Invalid params");
      this.initialized = true;
      return encodeResult(id, initializeResult(this.version));
    }
    if (!this.initialized) return encodeError(id, ErrorCode.NotInitialized, "Not initialized");
    const handler = this.methods.get(method);
    if (!handler) return encodeError(id, ErrorCode.MethodNotFound, "Method not found");
    try {
      return encodeResult(id, (await handler(params)) ?? null);
    } catch {
      // The reason stays out of the reply: handler errors may carry paths or provider text.
      this.diag(`handler failed: ${method.slice(0, 64)}`);
      return encodeError(id, ErrorCode.InternalError, "Internal error");
    }
  }
}
