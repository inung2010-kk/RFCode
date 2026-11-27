// rf-engine entry: stdio JSON-RPC, no ports, no UI (RF-ENGINE-ARCH §2, §2.4).
import pkg from "../package.json";
import { LineFramer, LineTooLong } from "./protocol/jsonrpc";
import { createOutput, diagLine } from "./protocol/output";
import { Connection } from "./protocol/server";

/** Diagnostics go to stderr only, one capped line each (§2.4: the app limits and never echoes it). */
const diag = (msg: string): void => {
  process.stderr.write(diagLine(msg));
};

// stdout belongs to the protocol serializer (§5.1 M2). A stray console.log would corrupt the stream,
// so route the console to stderr for anything bundled in later.
console.log = console.info = console.debug = (...a: unknown[]) => diag(a.map(String).join(" "));

async function main(): Promise<number> {
  const conn = new Connection(pkg.version, diag);
  const framer = new LineFramer();
  const write = createOutput(process.stdout);
  try {
    for await (const chunk of Bun.stdin.stream()) {
      for (const line of framer.push(chunk)) {
        const out = await conn.handle(line);
        // Awaiting also stops reading stdin while stdout is full, so the backlog stays in the client's pipe.
        if (out !== null) await write(out);
      }
    }
  } catch (e) {
    // An oversized line means a broken or hostile peer: stop instead of buffering without limit.
    diag(e instanceof LineTooLong ? e.message : "stdin read failed");
    return 2;
  }
  // stdin EOF: the app went away, so the engine ends too (§2.4).
  return 0;
}

process.exitCode = await main();
