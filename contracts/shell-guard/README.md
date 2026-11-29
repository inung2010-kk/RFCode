# Shell-guard contract (E4, Rust port)

The engine refuses some shell commands before they reach the approval card (RF-ENGINE-ARCH §5.1).
The decision is already implemented and tested in rf-code: `shellRefusal` in `packages/rf-code/src/guards.mjs`.
The Rust engine (`engine-rust/`) ports it, and this directory pins the verdicts the port must reproduce.

- `cases.jsonl`: one case per line, `{"id","cmd","refusal"}`. `refusal` is `null` (the guard passes the command to
  the approval step) or the exact refusal sentence the old guard returns. It is generated; do not edit it by hand.
- `manifest.json`: source commit and file hash, generator settings, counts per group, SHA-256 of `cases.jsonl`,
  and the distinct refusal sentences.
- `generate.mjs`: rebuilds both files from an rf-code checkout. Output is deterministic (fixed fuzz seed).
- `verify.mjs`: checks the files, and checks a port through a line adapter.

```sh
node contracts/shell-guard/verify.mjs                          # files are consistent
node contracts/shell-guard/verify.mjs --old <rf-code checkout> # the old guard still agrees
node contracts/shell-guard/verify.mjs --adapter <program> ...  # a port agrees (1190/1190 or it fails)
node contracts/shell-guard/generate.mjs <rf-code checkout> 3000
```

The adapter reads one JSON string per stdin line and writes `null` or a JSON string per line, in order.
Input lines are pure ASCII (`\uXXXX` for every non-ASCII unit). This matters: an earlier version wrote raw
U+2028, and Node's line reader split the command there. A Rust adapter must not depend on that either.
The adapter for the Rust port should be a test-only example or integration test, not a flag of the release binary.

## Groups

| group | from | why |
|---|---|---|
| edge | written in `generate.mjs` | length limit (10,000 UTF-16 units, also with surrogate pairs), each control and invisible character class, blank runs, line joins, here-docs |
| c1..c8 | every command `scripts/probe/candidates-1..8.mjs` builds | the shapes found while the guard was probed against real shells |
| fuzz | every distinct command `fuzz-guard.mjs` builds, 3000 rounds, seed 1 | random nesting of quotes, expansions and substitutions |

The probe scripts are copied to a temporary folder and edited there (keep all commands, not only the passing ones;
run no shell). rf-code itself is not changed.

## Porting hazards (what makes byte-for-byte equality hard in Rust)

1. Length is `command.length` in JavaScript, which counts UTF-16 code units, not bytes or chars.
   Rust: `cmd.encode_utf16().count()`. Cases `edge-0009`/`edge-0010` check this with emoji.
2. The invisible-character test is one JavaScript regular expression with `u` flag:
   `[^\S \n\t]`, `\p{Cf}`, `\p{Cc}` not after `\n`/`\t`, `\p{Default_Ignorable_Code_Point}`, U+2800, U+FFF0–FFF8.
   JavaScript `\s` is its own set (it includes U+FEFF and the Unicode `Space_Separator` class).
   The Rust `regex` crate's `\s` and Unicode tables can differ by Unicode version. Do not trust them; spell the
   sets out or check them against every `edge` case and a full code-point sweep.
3. Other regular expressions use JavaScript semantics (lookbehind, `\b`, lazy quantifiers). Port each by hand.
4. Refusal sentences are part of the contract: the model reads them. They must match exactly, including
   backticks and the `…` character.
5. `SHELL_MARKER`, `onlyMarker`, `prepareShell` and `reviewDecision` are not ported (RF-ENGINE-ARCH §5.1:
   they patched opencode, which the engine does not use). File checks (`isEnvFile` and others) become E7's
   secret-file check.
6. rf-code is the source of the decisions only. No opencode code is copied (it was never in `guards.mjs`).

## Not covered here

- Running the commands in a real shell (that is fuzz-guard's original job; the Rust port should keep a
  separate fuzz test against `/bin/zsh -f -c`, the shell the bash tool uses, RF-ENGINE-ARCH v1.5.3 §2.4).
- E5 permission rules, E6 paths, E9 bash/PATH: separate contracts, separate PRs.
- One known text difference (GUARD #17 LOW-3): a refusal quotes the first 40 UTF-16 units of the word. When
  unit 40 is the first half of a surrogate pair, JavaScript keeps the lone half and Rust stops before the pair.
  The verdict (refused or not) is the same; only the last character of that sentence differs. The corpus has no
  such case.
