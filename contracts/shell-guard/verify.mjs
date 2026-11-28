// Checks the shell-guard contract.
//
//   node contracts/shell-guard/verify.mjs
//       cases.jsonl matches manifest.json (hash, counts, fields).
//   node contracts/shell-guard/verify.mjs --old <rf-code checkout>
//       the old guard still gives every verdict in cases.jsonl.
//   node contracts/shell-guard/verify.mjs --adapter <program> [args...]
//       a port gives every verdict. The program reads one JSON string (a
//       command) per stdin line and writes one line per command: `null` or a
//       JSON string (the refusal), in the same order. It must print nothing else.
//       Input lines are pure ASCII: every non-ASCII code unit is written as
//       \uXXXX, so U+2028/U+2029 inside a command cannot split a line.
import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const here = path.dirname(new URL(import.meta.url).pathname);
const raw = fs.readFileSync(path.join(here, "cases.jsonl"), "utf8");
const manifest = JSON.parse(fs.readFileSync(path.join(here, "manifest.json"), "utf8"));
const fail = (msg) => { console.error(`FAIL ${msg}`); process.exit(1); };

const sha = createHash("sha256").update(raw).digest("hex");
if (sha !== manifest.cases.sha256) fail(`cases.jsonl sha256 ${sha} != manifest ${manifest.cases.sha256}`);
const cases = raw.trimEnd().split("\n").map((line, i) => {
  const c = JSON.parse(line);
  if (Object.keys(c).join() !== "id,cmd,refusal") fail(`line ${i + 1}: fields`);
  if (typeof c.cmd !== "string" || !(c.refusal === null || typeof c.refusal === "string")) fail(`line ${i + 1}: types`);
  return c;
});
if (cases.length !== manifest.cases.total) fail("case count");
if (new Set(cases.map((c) => c.id)).size !== cases.length) fail("duplicate id");
if (cases.filter((c) => c.refusal !== null).length !== manifest.cases.refused) fail("refused count");
const refusals = [...new Set(cases.map((c) => c.refusal).filter((r) => r !== null))].sort();
if (JSON.stringify(refusals) !== JSON.stringify(manifest.refusals)) fail("refusal texts");

let got;
const [mode, ...rest] = process.argv.slice(2);
if (mode === "--old") {
  const { shellRefusal } = await import(path.resolve(rest[0], "packages/rf-code/src/guards.mjs"));
  got = cases.map((c) => shellRefusal(c.cmd));
} else if (mode === "--adapter") {
  const ascii = (s) => JSON.stringify(s).replace(/[\u0080-\uffff]/g, (ch) => "\\u" + ch.charCodeAt(0).toString(16).padStart(4, "0"));
  const input = cases.map((c) => ascii(c.cmd)).join("\n") + "\n";
  if (/[^\x00-\x7f]/.test(input)) fail("adapter input is not ASCII");
  const ran = spawnSync(rest[0], rest.slice(1), { input, encoding: "utf8", maxBuffer: 64 << 20 });
  if (ran.status !== 0) fail(`adapter exited ${ran.status}: ${ran.stderr.slice(0, 500)}`);
  const lines = ran.stdout.trimEnd().split("\n");
  if (lines.length !== cases.length) fail(`adapter wrote ${lines.length} lines for ${cases.length} cases`);
  got = lines.map((l) => JSON.parse(l));
} else if (mode !== undefined) fail(`unknown option ${mode}`);

let wrong = 0;
if (got) cases.forEach((c, i) => {
  if (got[i] === c.refusal) return;
  if (++wrong <= 20) console.error(`${c.id} ${JSON.stringify(c.cmd)}\n  want ${JSON.stringify(c.refusal)}\n  got  ${JSON.stringify(got[i])}`);
});
if (wrong) fail(`${wrong} of ${cases.length} verdicts differ`);
console.log(`ok ${cases.length} cases (${manifest.cases.refused} refused)${got ? `, ${mode} verdicts identical` : ""}`);
