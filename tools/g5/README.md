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
runs npm or a shell. It uses a narrow `steps:` and block-scalar tracker, not a
general YAML parser. Install evidence is an exact-line allowlist:

- In `.github/**/*.yml` and `.github/**/*.yaml`, evidence is one of:
  - an exact inline `run: npm ci --ignore-scripts` (with an optional `- ` list
    marker) on a direct `run` key of a `steps:` list item, where the next
    non-empty line is not more indented than the `run` key. A `steps:` list
    may place its `- ` items at the same indentation as the `steps:` key or
    deeper. Blank and spaces-only lines are skipped; a tab-only line or a
    deeper comment counts as a continuation and fails; or
  - an exact bare `npm ci --ignore-scripts` line inside a block whose header is
    exactly `run: |` (no `|-`, `|2`, `>`, comment, tag or anchor) and whose
    `run` key is a direct key of a `steps:` list item.
- A `run` key nested inside a step but not direct is `FAIL`, including `run`
  under `env:`, `with:`, `inputs:` or any other mapping, even when the value is
  a benign command. A `run` outside a workflow job's `steps:` list is never
  evidence; a `run: |` block or an npm line there is `FAIL`. A `steps:` key
  under `matrix:`, `with:`, `env:` or another non-job mapping is not a steps
  list and cannot provide evidence.
- An `if:` condition on the step or on its job is `FAIL`, even when the
  condition is expected to be true. An explicit YAML key (`? key`) anywhere in
  a workflow or action file is `FAIL`, regardless of the key name: `? if`,
  `? shell`, `? defaults`, `? jobs`, `? run`, the compact `- ? shell` form and
  nested `- - ? key` are all findings. A double-quoted key containing a
  backslash escape (`"sh\x65ll"`, `"i\x66"`, `"def\x61ults"`) and a
  single-quoted key containing an escaped quote (`'sh''ell'`) are also
  `FAIL`; the gate does not decode YAML escapes. In a compact `steps:` list, a
  `- if:` on a different step
  is that step's own condition, not the job `if:`; a job-level `if:` without
  the list dash still fails. A step `shell:` value other than exactly `bash`,
  a job `defaults.run.shell` value other than exactly `bash`, and a
  workflow-level `defaults.run.shell` value other than exactly `bash` are
  `FAIL`. `shell: bash` matches GitHub's default shell and is accepted,
  including in composite actions. `shell: sh`, `shell: bash {0}`, `shell:
  "bash"`, `shell:` with no value and every other value fail closed. A flow
  collection in the value of `defaults`, `defaults.run` or `shell` is also
  `FAIL`, whether it starts on the same line or the next line, even when it
  contains `shell: bash`; write the block form instead.
- `steps:` is a job's step list only under a top-level `jobs:` mapping
  (indent 0). In `action.yml` or `action.yaml`, it is a step list only under a
  top-level `runs:` key (indent 0). A `steps:` under `env:`, `with:`, `matrix:`,
  a nested `jobs:` or a workflow `runs:` is not a step list and cannot provide
  evidence.
- A flow collection (`{ ... }` or `[ ... ]`) inside a `jobs.*.steps` or
  `runs.steps` subtree is `FAIL` and cannot provide evidence: same line or the
  next line, at any value position, after any key spelling including quoted or
  spaced keys. A flow value of `jobs`, `steps`, `runs`, or of a job name
  directly under `jobs` is also `FAIL`. Multi-line `- {` / exact install line /
  `, shell: ... }` forms are included. Flow collections outside steps, such as
  `strategy.matrix.include: - { os: ..., target: ... }`, `on: [push]`,
  `permissions:`, `needs: [ ... ]` and `services: ports: [...]`, are allowed.
  An `env` value is an exception: it must be a plain block mapping at
  workflow, job and step level, so a flow `env: { ... }` fails. A plain scalar
  brace such as `run: echo {a}` is
  not a flow start. A key token is quoted only when its first character is a
  quote, and a plain-key separator colon counts only when a space or the end
  of the line follows it, so `a:b: {` and `it's: {` are still flow values. A
  one-line flow `with: { k: v }` inside a step is intentionally `FAIL`
  (fail-closed by design); write it as a block mapping instead:
  `with:` then indented `k: v`.
- A file with more than one YAML document, a `...` document end, or a duplicate
  mapping key is `FAIL`. A single leading `---` is allowed. A `---` line inside
  a block scalar (`run: |`, `run: >`, or another block header) is block content,
  not a document marker. Duplicate keys are detected per mapping and per
  sequence item, so the same key name in separate steps is not a duplicate.
- In a scanned shell file (`*.sh`, `*.bash`, `*.zsh`, `.husky/**`, a shebang
  script with no extension, `.envrc`), `Makefile`, lowercase `makefile`,
  `GNUmakefile`, `Makefile.*`, `*.mk`, `justfile` or a `package.json` `scripts`
  value, only the exact bare line `npm ci --ignore-scripts` is evidence.
- Every other line containing the word `npm` (case-insensitive, so `NPM` and
  `Npm` count) or the token `ignore-scripts` is `FAIL`, with path and line.
  Comments, step names, echo text, quoted scalars, flow syntax, connectors,
  extra options, short abbreviations (`--ig`, `--ign`, `--no-ign`) and `=value`
  forms are findings. The only non-command exception is the exact YAML key
  `cache: npm`; `cache: 'npm'`, `cache: npm # comment` and every other spelling
  are findings.
- Other `run` block headers (`>`, `>-`, `>2`, `|2`, `|-`, `run :`, `"run":`,
  and headers with comments, tags or anchors) are findings. A `run: |` block
  under `with:`, an inline `run:` under `with:` and a folded block under
  `with:` are findings, because they are action inputs, not workflow steps.
- Any YAML anchor (`&`), alias (`*`) or tag (`!`) at a value start in a
  scanned YAML file fails the whole file. A value start is line start after
  indentation and list markers, after a mapping colon (including a quoted key
  and `:` without a space), or inside a flow (including a continuation line)
  after `[`, `{` or `,`. A `!` or `&` in the middle of a value is plain text,
  so `github.event_name != 'pull_request'`, `make && test`,
  `run: echo hi, !x` and `${{ !cancelled() }}` are allowed. Content lines of a
  `run: |` or `run: >` block are also plain text, so `&&`, `*.txt` and a
  leading `!` there are allowed. A value that starts with `&a`, `*a`, `!tag`
  or `!!str` still fails.
- In a `steps:`, `runs:`, `defaults:` or `with:` subtree, and for the `shell`,
  `run`, `uses`, `if` and `with` keys, a value must be on one line. Only
  explicit block scalars (`|` and `>`) may span lines. A more-indented line
  after an inline value, or a plain value on the line after one of those keys,
  is `FAIL` (`plain YAML scalar continues on the next line`). The shell value
  is also checked independently: a deeper line after `shell:` fails even when
  it is indented by a single space, follows a blank line, or follows a comment
  at any indentation (`shell value continues on the next line`). This catches
  `shell: bash` followed by a deeper `-c '...' {0}` continuation. Write the
  value on one line or use a block scalar such as `run: |`.
- A multi-line `if:` fails even when it belongs to another job or step and is
  unrelated to install, because the plain scalar continuation is ambiguous.
  Use a folded block instead (fail-closed by design):

  ```yaml
  # FAIL
  if: github.event_name == 'push' &&
    github.ref == 'refs/heads/main'

  # PASS
  if: >-
    github.event_name == 'push' &&
    github.ref == 'refs/heads/main'
  ```
- `env` at workflow, job or step level must be a plain block mapping. These
  names fail the whole file in any casing: `NODE_OPTIONS` (only when its value
  uses `--require`, `-r`, `--import`, `--loader` or `--experimental-loader`,
  or contains an expression or a backslash escape), `BASH_ENV`, `ENV`,
  `LD_PRELOAD`, `LD_LIBRARY_PATH`,
  `DYLD_*` (prefix), `PYTHONSTARTUP`, `PERL5OPT`, `RUBYOPT`, `NODE_PATH`,
  `npm_config_*` / `NPM_CONFIG_*` (prefix), `SHELLOPTS` and `PROMPT_COMMAND`.
  `NODE_OPTIONS: --max-old-space-size=4096` still passes. A flow mapping, an
  anchor or alias, a merge key (`<<`) or a whole-value `${{ ... }}` expression
  is not a plain mapping and fails. A block scalar or plain scalar that
  continues onto the next line also fails. A job whose id is `env` is not an
  env mapping and is judged as a job.
- CR, NBSP, NEL, line separator, paragraph separator, vertical tab, form feed,
  other non-ASCII whitespace, NUL, ESC, DEL and other control characters
  (except space, tab and LF) fail the whole file. Unicode format characters
  (Cf) such as ZWSP, ZWNJ, ZWJ, RLO/LRO, bidi isolates and soft hyphen also
  fail the whole file. Hangul fillers U+115F, U+1160, U+3164 and U+FFA0,
  braille blank U+2800, combining grapheme joiner U+034F, variation selectors
  U+FE00 to U+FE0F and U+E0100 to U+E01EF, private-use characters (Co) and
  unassigned characters (Cn) also fail. Printable emoji (So) are allowed,
  except when the sequence uses a variation selector, which fails on its own.
  Cf, Co and Cn use a fixed Unicode 17.0 range table, not the running Python
  build's Unicode database, so every environment gives the same verdict; a
  character assigned after Unicode 17.0 is treated as unassigned and fails. A
  UTF-8 BOM is allowed only at the very start of a file; a BOM anywhere else
  fails. CRLF files fail; save workflows and scripts as LF. The text is never
  normalized or stripped of these characters before the check.
- The hidden-character rule applies to the whole text of every scanned file,
  including the whole `package.json`, not only its `scripts` values. A
  package.json `description` with an NBSP or U+3000, or a Latin-1 comment read
  as U+FFFD, fails even when the file has no `npm` line. The npm line rules
  themselves still apply only to `scripts` values in package.json.
- There is no nopt normalization and no shell parsing. `--ignore-scripts` must
  be that exact lowercase token. `--ignore-scripts=true`,
  `--ignore-scripts=false`, `--ignore-scripts false`, `--no-ignore-scripts`
  and every abbreviation are `FAIL`.
- False positives are intentional and must be fixed in the workflow, not by
  teaching the gate shell or YAML semantics. A step name `Install npm deps`,
  an echo containing `npm`, a YAML anchor, a CRLF file, `!cancelled()`, an
  emoji ZWJ sequence or variation selector, a `description` with a non-breaking
  space, a `shell: sh`, a multi-line `if:` without `>-`, a startup env name
  such as `NODE_OPTIONS: --require ...` or `BASH_ENV`, a flow `env: { ... }`,
  and a CI folder name that is a symbolic link all block the gate by design.

Scanned inputs are every regular file under `.github/**`, `.circleci/**`,
`.buildkite/**`, `.husky/**`, `.devcontainer/**` and `.gitlab/**`; the CI files
`.gitlab-ci.yml`, `.travis.yml`, `appveyor.yml`, `azure-pipelines.yml`,
`bitbucket-pipelines.yml`, `.drone.yml`, `.woodpecker.yml`, `.cirrus.yml`,
`cloudbuild.yaml` and `Jenkinsfile`; `action.yml` and `action.yaml`; `Taskfile*`;
every `package.json` outside generated directories; every `*.sh`, `*.bash`,
`*.zsh`, `*.mk`, `*.ps1`, `*.fish`, `makefile`, `GNUmakefile`, `Makefile.*`,
`Makefile`, `justfile`, `.bashrc`, `.bash_profile`, `.zshrc`, `.zprofile`,
`.zshenv`, `.profile`, `.envrc`, `Dockerfile*`, `*.Dockerfile`, `Containerfile*`,
`compose*.yml`, `compose*.yaml`, `docker-compose*`, `.pre-commit-config.yaml`,
`lefthook*.yml`, `lefthook*.yaml`, `lefthook*.json`, `lefthook*.toml`,
`.lefthook*.yml`, `.lefthook*.yaml`, `.lefthook*.json` and `.lefthook*.toml`;
and extensionless files whose first two bytes are `#!`. Generated directories
(`.git`, `node_modules`, `target`, `dist`, `build`, `.venv`, `venv`) are not
scanned. CI folder and file names are matched case-insensitively for scanning,
so `.HUSKY`, `.Husky`, `.DevContainer` and `.GitHub` are inspected exactly like
their lowercase forms. Positive evidence requires the exact canonical name:
`.github` (not `.GitHub`), `.husky` (not `.HUSKY`), `package.json` (not
`Package.JSON`), and `action.yml`/`action.yaml` (not case variants). These case
variants are still scanned and their npm lines still fail, but a correct line
inside them is `MISSING`, not evidence. Symbolic links are not followed. A link
fails when the link itself is a scanned path (for example a `.github`, `.husky`
or `.devcontainer` folder name, even if its target is empty), when any
component of a scanned path is a link, or when a candidate file is reachable
through a linked folder. Unrelated links are ignored; a dangling link or a link
loop that does not reach a candidate file is ignored. Only a repository-root
`.github` (the first path component) or `.husky` can provide positive evidence;
a nested `sub/.github` or `sub/.husky` is still scanned but is `MISSING`, not
evidence. Only the `.github` YAML,
`action.yml` or `action.yaml`, shell, Makefile/justfile and package.json forms
above can provide positive evidence; other CI files are scan-only and cannot
satisfy `--require-install-evidence`.

Documented limits: extensionless files without a `#!` line, and `.sh` or
package.json files under `build/` or `dist/`, are not scanned; package.json
fields other than `scripts` are not judged for npm lines (but the whole file
still gets the hidden-character check); duplicate keys inside a flow mapping
(`{a: 1, a: 2}`) are not detected; an explicit key inside a flow mapping
(`{? key: value}`) is not parsed, though a flow line with npm is still a
finding; `.gitlab-ci.yml` include targets outside
`.gitlab/**` are not followed; indirect execution (writing an npm command to a
file and running that file later) is not detected; spelling variants
(`n''pm`, `n\pm`, `${N}pm`, a YAML double-quoted `"n\x70m"`), a backslash
continuation on the line before a command, heredoc bodies, `pnpm`, `yarn`,
`npx` and `node` child processes are not detected. Files are read as UTF-8 with
replacement, so any U+FFFD in a scanned file fails even without the word `npm`.
Add `--require-install-evidence` when the release checklist needs a matching CI
or script line; without it, a missing line is recorded as `MISSING`, not
silently treated as proof. A lifecycle allowlist outside this protected
`tools/g5/` directory is always `INCOMPLETE`; so is a missing or mismatched
`trust.json`.

## Normal Node CI example

The install-evidence gate deliberately fails on every npm line except the
exact install line and the exact `cache: npm` key. This is a policy, not a
parser limitation: a normal Node workflow must write other package scripts as
`node --run <script>`, `npx`, or a separate script file. The workflow below is
the supported shape and is kept as a PASS self-test case.

```yaml
name: CI

on:
  push:
    branches: [main]
  pull_request:
    branches: [main]

permissions:
  contents: read

concurrency:
  group: ci-${{ github.ref }}
  cancel-in-progress: true

jobs:
  test:
    name: Test (Node ${{ matrix.node }}, ${{ matrix.os }})
    runs-on: ${{ matrix.os }}
    timeout-minutes: 15
    strategy:
      fail-fast: false
      matrix:
        os: [ubuntu-latest, macos-latest]
        node: [18, 20, 22]
        include:
          - os: ubuntu-latest
            node: 20
            coverage: true
    env:
      CI: true
      NODE_OPTIONS: --max-old-space-size=4096
    steps:
      - name: Checkout
        uses: actions/checkout@v4

      - name: Setup Node
        uses: actions/setup-node@v4
        with:
          node-version: ${{ matrix.node }}
          cache: npm

      - name: Install
        run: npm ci --ignore-scripts

      - name: Lint
        run: node --run lint

      - name: Test
        run: |
          node --run test
          if [ -f coverage/lcov.info ] && [ "${{ matrix.coverage }}" = "true" ]; then
            echo "coverage ok"
          fi

      - name: Build
        run: |
          node --run build && ls dist/*.js

      - name: Upload coverage
        if: ${{ matrix.coverage }}
        uses: actions/upload-artifact@v4
        with:
          name: coverage
          path: coverage/
          retention-days: 7
```

A one-line flow `with: { k: v }` is not part of this shape: write `with:` and
an indented block mapping. A quoted scalar must close on its own line; use a
`run: |` block for multi-line shell text. The quote rule is deliberately
broader than YAML: a quote after line start, whitespace, `[`, `{`, `,`, `:` or
`-` opens a scalar, so an unmatched quote in a plain value also fails closed.
Examples: `run: echo "hi` and `name: Check 'em all`. Fix them by quoting the
whole value (`run: 'echo "hi'`, `name: "Check 'em all"`) or by using a `run: |`
block. Content lines of a `run: |` or `run: >` block are exempt and may
contain unmatched quotes.

## desktop Cargo.lock gate

`tools/g5_cargo_lock_diff.py` compares before/after `apps/desktop/Cargo.lock`
and combines the after side with a
`cargo metadata --filter-platform aarch64-apple-darwin --locked --offline` JSON.
Added/changed registry crates must have a checksum, license, a `registry+` or
`sparse+` resolve node whose registry source equals the package `source`, and a
present `features` key whose elements are all strings. An empty `features`
array is valid. A missing `features` key, a non-list `features` value, a list
with a non-string element, a missing registry resolve node, a registry source
that does not match the node id, or a `Cargo.lock` source that does not match
the metadata package source is `FAIL`; the cases are reported separately. A
registry package is never filled from a `path+` node. A `sparse+` source is
treated as a registry and gets the same checksum, advisory, feature and source
checks. A `path+` or missing source is a local package and needs a license but
no checksum. Any other source (`git+`, `hg+` and so on) is `FAIL`
(`unsupported non-registry source`) because it cannot be verified with the
registry metadata rules. If the same name@version
appears more than once among metadata packages or resolve nodes, the entry is
`FAIL` (`duplicate name@version in metadata`). Advisory data is required for a
non-empty diff; missing data is `INCOMPLETE`. The tool records the
crypto-related set separately and never calls cargo itself.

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
