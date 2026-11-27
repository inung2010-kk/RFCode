// Line-delimited JSON-RPC 2.0 over stdio (RF-ENGINE-ARCH §2). One message per line, UTF-8, "\n" ends a line.

export type Id = string | number;

export const ErrorCode = {
  ParseError: -32700,
  InvalidRequest: -32600,
  MethodNotFound: -32601,
  InvalidParams: -32602,
  InternalError: -32603,
  /** Server-defined range: a request other than initialize arrived first. */
  NotInitialized: -32002,
} as const;

/** Longest line accepted, in bytes, the same cap the Swift side uses (§2.5, GUARD LOW-3). */
export const MAX_LINE_BYTES = 8 * 1024 * 1024;

export class LineTooLong extends Error {
  constructor() {
    super(`line exceeds ${MAX_LINE_BYTES} bytes`);
  }
}

/** Splits a byte stream into lines. The unfinished tail is held under the same cap as a whole line. */
export class LineFramer {
  private parts: Uint8Array[] = [];
  private held = 0;

  constructor(private readonly max = MAX_LINE_BYTES) {}

  push(chunk: Uint8Array): Uint8Array[] {
    const out: Uint8Array[] = [];
    let start = 0;
    for (let nl = chunk.indexOf(10); nl !== -1; nl = chunk.indexOf(10, start)) {
      this.take(chunk.subarray(start, nl));
      out.push(this.flush());
      start = nl + 1;
    }
    if (start < chunk.length) this.take(chunk.subarray(start));
    return out;
  }

  private take(piece: Uint8Array): void {
    this.held += piece.length;
    if (this.held > this.max) throw new LineTooLong();
    if (piece.length) this.parts.push(piece.slice());
  }

  private flush(): Uint8Array {
    const line = new Uint8Array(this.held);
    let at = 0;
    for (const p of this.parts) {
      line.set(p, at);
      at += p.length;
    }
    this.parts = [];
    this.held = 0;
    return line;
  }
}

export type Incoming =
  | { kind: "request"; id: Id; method: string; params: unknown }
  | { kind: "notification"; method: string; params: unknown }
  | { kind: "response"; id: Id | null }
  | { kind: "invalid"; id: Id | null; code: number; message: string };

const utf8 = new TextDecoder("utf-8", { fatal: true });

function isId(v: unknown): v is Id {
  return typeof v === "string" || (typeof v === "number" && Number.isInteger(v));
}

/** Parses one line. Never throws; anything malformed comes back as kind "invalid". */
export function parseLine(bytes: Uint8Array): Incoming {
  let text: string;
  let msg: unknown;
  try {
    text = utf8.decode(bytes);
    if (text.endsWith("\r")) text = text.slice(0, -1);
    msg = JSON.parse(text);
  } catch {
    return { kind: "invalid", id: null, code: ErrorCode.ParseError, message: "Parse error" };
  }
  if (typeof msg !== "object" || msg === null || Array.isArray(msg)) {
    // Batches are not part of ACP; refuse them rather than half-support them.
    return { kind: "invalid", id: null, code: ErrorCode.InvalidRequest, message: "Invalid Request" };
  }
  const m = msg as Record<string, unknown>;
  const id = "id" in m ? m.id : undefined;
  const badId = id !== undefined && !isId(id);
  if (m.jsonrpc !== "2.0" || badId) {
    return { kind: "invalid", id: isId(id) ? id : null, code: ErrorCode.InvalidRequest, message: "Invalid Request" };
  }
  if (!("method" in m) && ("result" in m || "error" in m)) return { kind: "response", id: (id as Id) ?? null };
  if (typeof m.method !== "string" || m.method === "") {
    return { kind: "invalid", id: (id as Id) ?? null, code: ErrorCode.InvalidRequest, message: "Invalid Request" };
  }
  if ("params" in m && (typeof m.params !== "object" || m.params === null)) {
    return { kind: "invalid", id: (id as Id) ?? null, code: ErrorCode.InvalidRequest, message: "Invalid Request" };
  }
  if (id === undefined) return { kind: "notification", method: m.method, params: m.params };
  return { kind: "request", id, method: m.method, params: m.params };
}

/** The only way anything reaches stdout. JSON.stringify escapes newlines, so each message stays on one line. */
export function encodeResult(id: Id, result: unknown): string {
  return JSON.stringify({ jsonrpc: "2.0", id, result }) + "\n";
}

export function encodeError(id: Id | null, code: number, message: string): string {
  return JSON.stringify({ jsonrpc: "2.0", id, error: { code, message } }) + "\n";
}
