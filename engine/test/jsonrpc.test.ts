import { describe, expect, test } from "bun:test";
import { encodeError, ErrorCode, LineFramer, LineTooLong, parseLine } from "../src/protocol/jsonrpc";

const enc = (s: string) => new TextEncoder().encode(s);

describe("LineFramer", () => {
  test("splits lines across chunk boundaries", () => {
    const f = new LineFramer();
    expect(f.push(enc('{"a":'))).toEqual([]);
    const lines = f.push(enc('1}\n{"b":2}\n{"c"'));
    expect(lines.map((l) => new TextDecoder().decode(l))).toEqual(['{"a":1}', '{"b":2}']);
    expect(f.push(enc(":3}\n")).map((l) => new TextDecoder().decode(l))).toEqual(['{"c":3}']);
  });

  test("refuses a line longer than the cap, even before its newline arrives", () => {
    const f = new LineFramer(8);
    expect(() => f.push(enc("123456789"))).toThrow(LineTooLong);
    const g = new LineFramer(8);
    g.push(enc("1234"));
    expect(() => g.push(enc("56789\n"))).toThrow(LineTooLong);
    expect(new LineFramer(8).push(enc("12345678\n")).length).toBe(1);
  });
});

describe("parseLine", () => {
  test("malformed input becomes an error reply, never a throw", () => {
    expect(parseLine(enc("{nope"))).toMatchObject({ kind: "invalid", code: ErrorCode.ParseError, id: null });
    expect(parseLine(new Uint8Array([0xff, 0xfe]))).toMatchObject({ code: ErrorCode.ParseError });
    expect(parseLine(enc("[]"))).toMatchObject({ code: ErrorCode.InvalidRequest });
    expect(parseLine(enc('{"jsonrpc":"1.0","id":1,"method":"x"}'))).toMatchObject({ code: ErrorCode.InvalidRequest, id: 1 });
    expect(parseLine(enc('{"jsonrpc":"2.0","id":{},"method":"x"}'))).toMatchObject({ code: ErrorCode.InvalidRequest, id: null });
    expect(parseLine(enc('{"jsonrpc":"2.0","id":1.5,"method":"x"}'))).toMatchObject({ code: ErrorCode.InvalidRequest });
    expect(parseLine(enc('{"jsonrpc":"2.0","id":2,"method":"x","params":3}'))).toMatchObject({ code: ErrorCode.InvalidRequest, id: 2 });
  });

  test("accepts CRLF and tells requests from notifications", () => {
    expect(parseLine(enc('{"jsonrpc":"2.0","id":"a","method":"m"}\r'))).toEqual({ kind: "request", id: "a", method: "m", params: undefined });
    expect(parseLine(enc('{"jsonrpc":"2.0","method":"m"}'))).toMatchObject({ kind: "notification" });
  });

  test("encoded messages stay on one line", () => {
    expect(encodeError(1, -1, "a\nb").trimEnd()).not.toContain("\n");
  });
});
