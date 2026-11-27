// Runs the real entry over pipes: the shape the app sees (§2.4).
import { describe, expect, test } from "bun:test";
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { Connection } from "../src/protocol/server";

const ENTRY = join(import.meta.dir, "../src/main.ts");
const EXAMPLES = join(import.meta.dir, "../protocol-examples");

async function run(input: string) {
  const p = Bun.spawn(["bun", ENTRY], { stdin: "pipe", stdout: "pipe", stderr: "pipe", env: { PATH: process.env.PATH ?? "" } });
  p.stdin.write(input);
  await p.stdin.end();
  const [out, err, code] = await Promise.all([new Response(p.stdout).text(), new Response(p.stderr).text(), p.exited]);
  return { lines: out.split("\n").filter(Boolean).map((l) => JSON.parse(l)), err, code };
}

describe("rf-engine over stdio", () => {
  test("answers initialize, then exits 0 on stdin EOF", async () => {
    const r = await run('{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}\n');
    expect(r.code).toBe(0);
    expect(r.lines).toHaveLength(1);
    expect(r.lines[0].result.agentInfo.name).toBe("rf-engine");
  });

  test("stdout carries only JSON-RPC; garbage gets a parse error and the engine keeps going", async () => {
    const r = await run('not json\n{"jsonrpc":"2.0","method":"x"}\n{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":1}}\n');
    expect(r.lines.map((l) => l.error?.code ?? "ok")).toEqual([-32700, "ok"]);
    expect(r.lines.every((l) => l.jsonrpc === "2.0")).toBe(true);
  });

  test("an oversized line ends the engine with code 2 and a short stderr note", async () => {
    const r = await run("x".repeat(8 * 1024 * 1024 + 1));
    expect(r.code).toBe(2);
    expect(r.lines).toHaveLength(0);
    expect(r.err.length).toBeLessThan(300);
  });
});

// Contract files the Swift side decodes in S3 (§2.5). The engine must produce exactly these replies.
describe("protocol-examples", () => {
  for (const name of readdirSync(EXAMPLES).filter((f) => f.endsWith(".json"))) {
    test(name, async () => {
      const ex = JSON.parse(readFileSync(join(EXAMPLES, name), "utf8"));
      const c = new Connection(ex.engineVersion);
      let last: unknown = null;
      for (const step of ex.exchange) {
        const out = await c.handle(new TextEncoder().encode(JSON.stringify(step.send)));
        last = out === null ? null : JSON.parse(out);
        expect(last).toEqual(step.expect);
      }
    });
  }
});
