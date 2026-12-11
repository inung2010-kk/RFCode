# ADR 0008 — G4-B workspace binding and path policy

- Status: accepted for G4-B (2026-12-11)
- Contract: `g4/ARCH-g4b-folder-contract.md` (SHA-256 c7742fa7…3857), ATLAS-approved.

## Binding

One engine process binds one selected folder. The engine captures its startup directory FD,
canonical path and `(dev, ino, birthSec, birthNsec)` identity before reading requests. `open`
accepts only that same path and identity; it never rebinds to another root. `refresh` revalidates
the same binding. A root change cancels every running turn and pending approval in that engine.

The app must open a workspace before `session/new`/Send. Existing headless/scratch clients may keep
using unbound `session/new`; the G4-B simulation and previews require a bound root.

## Wire

```json
{"jsonrpc":"2.0","id":2,"method":"_rf/workspace/open","params":{"cwd":"/Users/example/Projects/App","expectedIdentity":{"dev":"1","ino":"42","birthSec":"1700000000","birthNsec":0}}}
{"jsonrpc":"2.0","id":2,"result":{"workspace":{"path":"/Users/example/Projects/App","identity":{"dev":"1","ino":"42","birthSec":"1700000000","birthNsec":0},"branch":null},"simulationOnly":true}}
{"jsonrpc":"2.0","id":3,"method":"_rf/workspace/refresh","params":{}}
```

`open` params are exactly `cwd` and `expectedIdentity`. `refresh` params are exactly `{}`.
Schema/type errors are `-32602` with no `data`. Policy refusals are `-32602` with
`error.data.code`: `workspace_forbidden`, `workspace_missing`, `workspace_changed`,
`workspace_not_bound`, `path_invalid`, `path_outside`, `path_symlink`, `path_hardlink`,
`path_protected`, `path_race`. IO/identity/local-filesystem failures are
`-32603` with `error.data.code: workspace_unavailable`. Paths and identities are never logged.

## Path policy (`crates/rf-path-policy`)

- Selection canonicalizes only the initial chooser symlink, then applies the fixed root/home/temp
  and protected-name rules to the canonical path.
- Every preview is a root-FD-relative, one-component `openat`/`statat` walk with `O_NOFOLLOW`
  (absolute root with `O_NOFOLLOW_ANY`), same-device checks, inode rechecks, and a leaf re-stat.
  Symlinks (including internal), hardlinks, directories, FIFOs/sockets/devices and protected names
  are refused. A missing leaf is allowed only after its whole parent chain was verified.
- The root handle is private; `revalidate` checks the open FD, its path and a fresh no-follow open.
  Deleted, renamed or replaced roots become `workspace_changed`.
- The only content read is `.git/HEAD`: regular single-link file, same device, 1..4096 bytes,
  read from the same opened FD, one `ref: refs/heads/<branch>` line with the branch grammar. Any
  anomaly returns a null branch; the folder stays usable.

## Simulation-only

The debug `test-provider` binary adds `[g4b:simulation]`. It emits one complete call with
`{"path":"g4b-simulation.txt"}`. The engine previews through the bound root and sends the real
display path as `toolCall.target`, title `Simulated write (no file changes)` and a hash binding the
args, root identity and relative target. Before accepting Allow it previews again and requires the
same root/leaf identity; on any change it fails with the policy code and executes nothing. Allow
only emits the existing `Simulated approval accepted; no tool executed.` text. Release builds do
not contain the test provider, and no write/execute/network path is added.
