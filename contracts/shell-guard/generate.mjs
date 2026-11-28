// Builds cases.jsonl: the verdicts of the old shell guard (rf-code
// packages/rf-code/src/guards.mjs, shellRefusal) on a fixed set of commands.
// The Rust port (E4) must give the same verdict, byte for byte, on every line.
//
//   node contracts/shell-guard/generate.mjs <rf-code checkout> [fuzz-iterations=3000]
//
// Inputs come from three places, in this order:
//   edge     boundary cases written here (length, blank and invisible characters)
//   c1..c8   every command the rf-code probe scripts build (candidates-1..8.mjs)
//   fuzz     every distinct command fuzz-guard.mjs builds with seed 1
// The probe scripts are copied into a temporary folder and edited there so they
// keep every command (not only the ones the guard lets through) and run no shell.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

const [source, fuzzArg] = process.argv.slice(2);
if (!source) throw new Error("usage: generate.mjs <rf-code checkout> [fuzz-iterations]");
const FUZZ = Number(fuzzArg ?? 3000);
const here = path.dirname(new URL(import.meta.url).pathname);
const git = (...args) => execFileSync("git", ["-C", source, ...args], { encoding: "utf8" }).trim();
const commit = git("rev-parse", "HEAD");
if (git("status", "--porcelain", "packages/rf-code")) throw new Error("rf-code checkout has local changes");

const work = fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), "rf-guard-corpus-"));
fs.cpSync(path.join(source, "packages/rf-code/src"), path.join(work, "src"), { recursive: true });
fs.mkdirSync(path.join(work, "scripts/probe"), { recursive: true });
const guardFile = path.join(work, "src/guards.mjs");
const { shellRefusal } = await import(guardFile);

function edit(text, from, to, file) {
  if (!text.includes(from)) throw new Error(`${file}: expected text not found: ${from}`);
  return text.replaceAll(from, to);
}

const edge = [
  "", " ", "\t\n", "\u3000", "ls", " ls ", "a".repeat(10_000), "a".repeat(10_001),
  "\u{1F600}".repeat(5_000), "\u{1F600}".repeat(5_001), // length counts UTF-16 units
  "ls\u0000", "ls\u0008", "ls\u000b", "ls\u000c", "ls\r", "ls\u001f", "ls\u007f", "ls\u0080", "ls\u009f",
  "ls\u00a0-l", "ls\u00ad", "ls\u034f", "ls\u061c", "ls\u115f", "ls\u1680", "ls\u180e", "ls\u2000", "ls\u200b",
  "ls\u200d", "ls\u2028", "ls\u2029", "ls\u202e", "ls\u2060", "ls\u2066", "ls\u2800", "ls\u3164", "ls\ufe0f",
  "ls\ufeff", "ls\ufff0", "ls\ufff8", "ls\ufff9", "ls\uffa0", "ls\u{e0001}", "ls\u{e0100}", "ls\u{1d173}",
  "echo 한글", "echo é", "echo e\u0301", "echo \u{1F600}",
  "echo" + " ".repeat(199) + "a", "echo" + " ".repeat(200) + "a", "echo" + "\t".repeat(200) + "a",
  "echo a" + "\n".repeat(19) + "echo b", "echo a" + "\n".repeat(20) + "echo b",
  "echo a \\\nb", "ec\\\nho a", "echo 'a\\\nb'", "cat <<E\nx\nE", "cat <<'E'\n$(x)\nE", "cat <<-E\n\tx\n\tE",
];

const cases = [];
const seen = new Set();
const add = (group, cmd) => {
  const key = group + "\u0000" + cmd;
  if (seen.has(key)) return;
  seen.add(key);
  const id = `${group}-${String(cases.filter((c) => c.group === group).length + 1).padStart(4, "0")}`;
  cases.push({ group, id, cmd, refusal: shellRefusal(cmd) });
};
for (const cmd of edge) add("edge", cmd);

for (let i = 1; i <= 8; i++) {
  const file = `candidates-${i}.mjs`;
  let text = fs.readFileSync(path.join(source, "packages/rf-code/scripts/probe", file), "utf8");
  const out = path.join(work, `c${i}.json`);
  text = edit(text, '"/tmp/oc2/cases.json"', JSON.stringify(out), file);
  if (i <= 6) text = edit(text, "JSON.stringify(pass.map(", "JSON.stringify(shapes.map(", file);
  fs.writeFileSync(path.join(work, "scripts/probe", file), text);
  execFileSync(process.execPath, [file], { cwd: path.join(work, "scripts/probe"), stdio: "ignore" });
  for (const [, cmd] of JSON.parse(fs.readFileSync(out, "utf8"))) add(`c${i}`, cmd);
}

{
  const file = "fuzz-guard.mjs";
  let text = fs.readFileSync(path.join(source, "packages/rf-code/scripts/probe", file), "utf8");
  const out = path.join(work, "fuzz.json");
  text = edit(text, ".filter(([name]) => spawnSync", ".filter(([name]) => false && spawnSync", file);
  text = edit(text, 'if (!text.includes("F") || seen.has(text)', 'if (!seen.has(text)) OUT.push(text);\n  if (!text.includes("F") || seen.has(text)', file);
  text = edit(text, "const seen = new Set();", "const seen = new Set(); const OUT = [];", file);
  text += `\nfs.writeFileSync(${JSON.stringify(out)}, JSON.stringify(OUT));\n`;
  fs.writeFileSync(path.join(work, "scripts/probe", file), text);
  execFileSync(process.execPath, [file, String(FUZZ), "1"], { cwd: path.join(work, "scripts/probe"), stdio: "ignore" });
  for (const cmd of JSON.parse(fs.readFileSync(out, "utf8"))) add("fuzz", cmd);
}
fs.rmSync(work, { recursive: true, force: true });

const lines = cases.map(({ id, cmd, refusal }) => JSON.stringify({ id, cmd, refusal })).join("\n") + "\n";
fs.writeFileSync(path.join(here, "cases.jsonl"), lines);
const sha = (s) => createHash("sha256").update(s).digest("hex");
const counts = {};
for (const c of cases) {
  counts[c.group] ??= { cases: 0, refused: 0 };
  counts[c.group].cases++;
  if (c.refusal !== null) counts[c.group].refused++;
}
const manifest = {
  format: 1,
  source: { repository: "inung2010-kk/rf-code", commit, file: "packages/rf-code/src/guards.mjs", sha256: sha(fs.readFileSync(path.join(source, "packages/rf-code/src/guards.mjs"))) },
  generator: { node: process.version, fuzz: { seed: 1, iterations: FUZZ } },
  cases: { total: cases.length, refused: cases.filter((c) => c.refusal !== null).length, sha256: sha(lines), groups: counts },
  refusals: [...new Set(cases.map((c) => c.refusal).filter((r) => r !== null))].sort(),
};
fs.writeFileSync(path.join(here, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
console.log(`cases ${manifest.cases.total}, refused ${manifest.cases.refused}, sha256 ${manifest.cases.sha256}`);
