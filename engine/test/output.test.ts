import { expect, test } from "bun:test";
import { rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createOutput, diagLine } from "../src/protocol/output";

test("createOutput: a full sink holds the next write until drain", async () => {
  const written: string[] = [];
  let drain = () => {};
  const write = createOutput({ write: (c) => (written.push(c), false), once: (_e, f) => (drain = f) });
  const a = write("a\n");
  const b = write("b\n");
  await Bun.sleep(5);
  expect(written).toEqual(["a\n"]);
  drain();
  await a;
  await Bun.sleep(1);
  expect(written).toEqual(["a\n", "b\n"]);
  drain();
  await b;
});

test("diagLine replaces every control character and keeps one capped line (LOW-1)", () => {
  expect(diagLine("a\rb\nc\u001b[31md\u0000e\u007ff\u0085g\u2028h\ti")).toBe("rf-engine: a b c [31md e f g h i\n");
  expect(diagLine("x".repeat(500)).length).toBe("rf-engine: ".length + 200 + 1);
});

// GUARD #3 MEDIUM-1: a client that stops reading stdout must stall the engine, not grow it.
// Same setup before the fix: ~210–229 MB RSS. With drain: ~30 MB.
test("unread stdout keeps engine memory bounded, and every reply arrives once read", async () => {
  const N = 300_000;
  const input = join(tmpdir(), `rf-engine-bp-${process.pid}.jsonl`);
  writeFileSync(input, '{"jsonrpc":"2.0","id":0,"method":"initialize","params":{"protocolVersion":1}}\n'.repeat(N + 1));
  try {
    // Bun.spawn drains its own "pipe" eagerly, so use a shell pipe whose reader sleeps 3 s first.
    const script = '{ "$0" "$1" < "$2" & echo $! >&2; wait $!; echo "exit=$?" >&2; } | { sleep 3; wc -l; }';
    const sh = Bun.spawn(["sh", "-c", script, process.execPath, join(import.meta.dir, "../src/main.ts"), input], {
      stdout: "pipe",
      stderr: "pipe",
      env: { PATH: process.env.PATH ?? "" },
    });
    const err = sh.stderr.getReader();
    let log = new TextDecoder().decode((await err.read()).value);
    const pid = Number(log.split("\n")[0]);
    await Bun.sleep(2000);
    const rssKb = Number(Bun.spawnSync(["ps", "-o", "rss=", "-p", String(pid)]).stdout.toString().trim());
    expect(rssKb).toBeGreaterThan(0); // still running: stalled, not finished
    expect(rssKb).toBeLessThan(100 * 1024);
    const count = Number((await new Response(sh.stdout).text()).trim());
    for (let r = await err.read(); !r.done; r = await err.read()) log += new TextDecoder().decode(r.value);
    expect(await sh.exited).toBe(0);
    expect(log).toContain("exit=0");
    expect(count).toBe(N + 1);
  } finally {
    rmSync(input, { force: true });
  }
}, 60_000);
