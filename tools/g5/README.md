# G5-1 gates

These tools are read-only gates for the G5 web UI dependency and Pro-public-zero
requirements. They use Python 3 standard library, bash and git only. They never
install packages, run lifecycle scripts, build candidate code, call Codex, read
HOME/Keychain, or push.

## npm transitive lock gate

`tools/g5_npm_lock_check.py` compares a `package-lock.json` with a baseline.
Every added or changed direct/transitive/optional resolution must have cached
registry metadata and pass:

- published at least 168 hours before the checked time;
- not deprecated and no advisory;
- no `preinstall`, `install`, or `postinstall` lifecycle script;
- a license;
- lock integrity equal to the registry `dist.integrity`;
- an `https://registry.npmjs.org/` resolved URL.

Missing lock, missing baseline, or missing metadata is `INCOMPLETE` (exit 2),
never an empty PASS. Registry reads are GET-only and can be cached with
`--cache-dir`; the cache is the offline recheck input. A separate
`--advisories` JSON map (`name@version` to advisory list) is required for a
non-empty diff; without it the gate is `INCOMPLETE`. The lock generator must
use `npm ci --ignore-scripts`.

ISO-8601 registry times must be timezone-aware; fractional seconds, `Z`,
`+00:00` and other offsets are accepted, while a naive timestamp or malformed
value fails closed. A nested lock entry marked `inBundle: true` without its own
resolved/integrity is accepted only when its registry parent has a verified
integrity and the parent manifest declares the child in
`bundleDependencies`/`bundledDependencies`; `true` means every parent
`dependencies` entry. All age, license, advisory and lifecycle checks still
apply. The only lifecycle exception is the exact `fsevents@2.3.3` record in
`npm-lifecycle-allowlist.json`; it requires
`--install-command "npm ci --ignore-scripts"` and
`apps/desktop/ui/.npmrc` containing an active `ignore-scripts=true` assignment.
The `.npmrc` is parsed as ini: only `key=value` assignments are accepted,
comment lines are ignored, the last assignment wins, and `ignore-scripts=false`
fails. The `key: value` colon form is not an npm assignment.

`--install-command` is a declaration, not an executed command. The gate never
runs npm, and it does not interpret shell or YAML. Install evidence is an exact
line allowlist:

- The only accepted lines are `npm ci --ignore-scripts` and
  `run: npm ci --ignore-scripts`, ignoring surrounding whitespace and one YAML
  list marker. A bare allowed line inside a `run: |` block is therefore
  accepted.
- Any line that contains the word `npm` in a scanned file and is not one of
  those exact lines is `FAIL`, with its path and line reported. This includes a
  comment, step name, echo text, quoted form, connector, extra option, short
  abbreviation (`--ig`, `--ign`, `--no-ign`), and `=value` form. The only
  non-command exception is the exact YAML key `cache: npm`; `cache: 'npm'`,
  `cache: npm # comment`, and every other spelling are findings.
- A line that contains the standalone token `ignore-scripts` and is not an
  exact allowed line is also a finding. This closes the folded-block case where
  a following line adds `--no-ignore-scripts` without containing the word
  `npm`.
- A folded `run: >` header is a finding: only a literal `run: |` block keeps
  each line standalone, and the gate refuses to guess how folded text joins.
  An exact `run:` line immediately followed by a more-indented shell
  connector (`&&`, `||`, `|`, `;`, `&`) is also a finding. A following `env:`
  mapping is not treated as a continuation.
- There is no nopt normalization and no shell parsing. `--ignore-scripts` must
  be that exact token. `--ignore-scripts=true`, `--ignore-scripts=false`,
  `--ignore-scripts false`, `--no-ignore-scripts` and every abbreviation are
  `FAIL`.
- False positives are intentional and must be fixed in the workflow, not by
  teaching the gate shell or YAML semantics. For example, a step name
  `Install npm deps` or an echo containing `npm` now blocks the gate; remove
  the word `npm` from that line or put it on an exact allowed line.

Scanned inputs are every regular file under `.github/**`, every `package.json`
outside generated directories (`scripts` values only), every `*.sh` and `*.mk`
file, and `Makefile`. Generated directories (`.git`, `node_modules`, `target`,
`dist`, `build`, `.venv`, `venv`) are not scanned. Documented limits: an
extensionless script such as `script/bootstrap` is not scanned; package.json
fields other than `scripts` are ignored; indirect execution (writing an npm
command to a file and running that file later) is not detected; files are read
as UTF-8 with replacement, so an unreadable blob that contains the byte word
`npm` fails closed. Add `--require-install-evidence` when the release checklist
needs a matching CI or script line; without it, a missing line is recorded as
`MISSING`, not silently treated as proof. A lifecycle allowlist outside this
protected `tools/g5/` directory is always `INCOMPLETE`; so is a missing or
mismatched `trust.json`.

## desktop Cargo.lock gate

`tools/g5_cargo_lock_diff.py` compares before/after `apps/desktop/Cargo.lock`
and combines the after side with a
`cargo metadata --filter-platform aarch64-apple-darwin --locked --offline` JSON.
Added/changed registry crates must have a checksum, license and resolved
features. Advisory data is required for a non-empty diff; missing data is
`INCOMPLETE`. The tool records the crypto-related set separately and never
calls cargo itself.

## G5-PRO-PUBLIC-ZERO v2

`tools/g5_pro_public_zero.py` loads `deny_inventory.json`,
`export_allowlist.json` and `trust.json` from this protected directory. Trust
records the SHA-256 of the scanner, inventory and allowlist; changing any of
them without updating trust makes the gate incomplete.

### Detection criteria

- Exact file SHA-256 match: fail.
- Normalized SHA-256 after comment and whitespace removal: fail.
- Structure SHA-256 after replacing identifiers/strings/numbers with
  placeholders: fail (detects rename-only edits).
- Token 5-gram shingle containment at least 0.55: fail (detects partial edits
  and code bundled with unrelated code; the candidate uses all shingles, not a
  bottom-k sample, and the line-count ratio is recorded but not used to skip).
- Shingle containment between 0.35 and 0.55: reported as a near miss, not a
  failure. Larger rewrites are the documented limitation; positive provenance
  review must cover them.
- `.map` and `.json`: `sourcesContent` and other large string values are parsed
  and scanned as separate items. A malformed `.map` is a finding. `.map` files
  are always excluded from export and rejected by publish-check.
- Inline source maps: any `sourceMappingURL=data:...` is a finding (release
  source maps are prohibited). The data URL is decoded (base64 or
  percent-encoded) and each `sourcesContent` value is scanned. A malformed
  base64 payload, non-JSON map, or decode failure is `invalid_inline_source_map`
  and fails closed.
- Long string literals: in `.js`, `.mjs`, `.cjs`, `.jsx`, `.ts`, `.tsx`, `.css`,
  `.html` and `.htm`, string literals of 128 UTF-8 bytes or more are decoded
  once (quote, double-quote and template forms, including `\n`, `\xHH`,
  `\uHHHH` and `\u{...}` escapes) and scanned as separate items. A whole-file
  unescape pass with quote delimiters neutralised also scans bundles where a
  regex literal makes quote pairing unreliable, such as a `?raw` string after
  `/'/g`, `/["']/` or ``/`/``. General `data:` URLs are decoded the same way.
  A malformed base64 data URL is `invalid_data_url` and fails closed.
- Nested payloads are never decoded again, so one payload cannot recurse into
  another. Per file, at most 1024 nested payloads and 4 MiB of decoded payload
  bytes are processed. JSON/Map files take at most 64 embedded strings and
  4 MiB; exceeding either limit is `embedded_limit` and fails, never a silent
  truncation. One exact large schema fixture,
  `engine-rust/src/provider/codex_c2/fixtures/ClientRequest.json`, is scanned
  without the 64-string cap (every string is still checked, up to the byte
  cap) and is recorded under `embedded_scan_unbounded`; it is not skipped.
- `fsevents.node` under `dist/` or a bundle is a finding.
- Paths under `ATLAS-g5-0`, `ATLAS-g5-0/chatcn-snapshot/pro`,
  `ATLAS-g5-1-ext19`, and `ATLAS-g5-1-ext19/src/pro`: fail.
- A candidate tree carrying a same-name scanner/inventory/allowlist/trust file
  outside `tools/g5/`: fail.
- Secret-looking token patterns, `vendor/chatcn/pro/` paths, and symlink escape:
  fail.

The inventory stores only paths, SHA-256 values and normalized token hashes.
It never stores a Pro source body, quote or line content. `trust.json` fixes
the scanner, inventory, allowlist and item/file counts; an inventory or count
change without a trust update is INCOMPLETE. A missing or empty inventory
origin is INCOMPLETE, never PASS.

### Export and certificates

Export accepts only allowlist matches and writes a plain file archive. Git
bundle, pack, object database and `fetch` are not accepted inputs. The output
tree is rescanned, and the certificate binds its tree hash to the scanner,
inventory and allowlist hashes. A push plan additionally requires a release key
file outside the tree and a certificate with the expected tree hash; the key
content is never printed.

### What is not proven locally

The repository server settings, direct push by a worker/admin, fork history,
wiki/page/discussion writes, and tag/attachment publishing are server-side
controls. Local tests mark them `UNRUN_SERVER` until CEO approval and repository
configuration. Test 18 (admin bypass empty) is explicitly unrun, not passed.
Test 11 (patch/idle/data/models/boundary/budget runtime behaviour) belongs to
SWIFT3/TEST; this tool covers the static category scan only.

`--self-test` uses synthetic fixtures only. It creates a synthetic deny
inventory and never reads a real Pro file. Its top-level status is
`PASS_WITH_UNRUN` when any server test is unrun, and the output reports
separate PASS, UNRUN and DELEGATED counts. `--require-complete` makes the
self-test exit 3 unless the status is exactly `PASS`; release checklists must
require `status == "PASS"`, not exit code 0 of the default mode. `history`
reports a `history_limit` failure instead of silently stopping at the object
cap.

The npm lifecycle allowlist contains only the exact `fsevents@2.3.3` exception
approved by ATLAS. It is valid only with `--install-command "npm ci
--ignore-scripts"` and `.npmrc` containing an active `ignore-scripts=true`; other
versions, integrity changes, or missing proof fail. `--install-command` is a
declaration; the gate never runs npm. Static CI/script evidence is recorded in
`installEvidence`, and `--require-install-evidence` turns a missing matching
line into INCOMPLETE (exit 2) for release use.

### Known undetected formats

- String literals in `.mts`, `.cts`, `.vue`, `.svelte`, `.txt` and other files
  outside `TEXT_LITERAL_SUFFIXES` are not extracted as separate items.
- An original split into fragments shorter than 128 UTF-8 bytes per literal is
  not matched by literal-level exact or fingerprint checks. Whole-file
  fingerprints still apply.
- Base64 that is decoded by application code without a `data:` prefix, such as
  `atob(...)`, is not decoded. Only `data:` URLs and inline source maps are
  decoded.
- These are deliberate escape formats, documented alongside the residual risk
  of a malicious public-repository writer and rewrites outside the fingerprint
  threshold.

### Shell parsing limits

- npm evidence parsing is conservative. A `;` inside a quoted argument is still
  split as a command boundary and can fail an otherwise safe command. Unknown
  npm options also fail closed because the gate cannot tell whether they consume
  the next token. Both are false-positive directions, never a pass-side bypass.
- `#` is treated as a comment only outside quotes. A quoted `#` is kept and can
  cause a fail if it is followed by an npm install token.
