# Desktop UI release checklist (Tester / Build)

Steps that the automated tests do not cover. Run them before a release build, and again whenever an
item below says so.

## Every Tauri version bump (GUARD m2 L-2)

The unit tests pin that `tauri.conf.json` uses the isolation pattern, but not the header Tauri puts on
the isolation envelope (`transport::ISOLATION_ENVELOPE_CONTENT_TYPE`). Only the real-app smoke runs
that path. When any `tauri*` crate or `@tauri-apps/*` package changes version:

1. Build a debug bundle with a test id: `TAURI_CONFIG='{"identifier":"kr.co.roadfinancial.rfcode.test.<suffix>"}'`
   and the same id in `Contents/Info.plist`.
2. Run `tools/g5-attach-smoke-selftest.sh`. All checks must be `ok`.
3. Run `tools/g5-attach-smoke.sh <bundle>`. It must print `PASS`, `rf-engine processes of this bundle
   left: 0`, `real ~/Library paths written for <id>: none` and `test-id paths left in the real
   ~/Library: 0`, and exit 0. The real `~/Library` is the account home's from the user record
   (`real ~/Library: … (from the user record)`), not the caller's `$HOME` (GUARD g51-3 L-1).
4. Keep the output with the release evidence.

## Test bundles (GUARD g51-2 M-1, m2 L-1)

- Never run a smoke or a manual check on a bundle with the shipping id `kr.co.roadfinancial.rfcode`.
  The smoke refuses it, and any id without `.test.` after the shipping id.
- Launch a manual test app with `HOME` and `CFFIXED_USER_HOME` set to the same empty temp folder.
  `HOME` alone moves only the app data folder; WebKit still writes `~/Library/WebKit/<id>` and
  `~/Library/Caches/<id>` unless `CFFIXED_USER_HOME` is set.
- Afterwards, delete only that test id's paths under the real `~/Library` (WebKit, Caches,
  HTTPStorages, Saved Application State, Preferences, Application Support), by exact name.

## Manual copy, cut and paste checks (GUARD g51-2 L-2)

- Before any manual ⌘C, ⌘X or ⌘V check, run `store=$(tools/clipboard-guard.sh save)`. It prints a
  new mktemp folder (mode 0700) that holds the saved text.
- After the check, run `tools/clipboard-guard.sh restore "$store"`; it must say `restored`, and it
  removes the folder. It refuses any folder that `save` did not make.
- Only text is kept: rich text or images on the clipboard are not saved or restored (known limit).
  Do not log or screenshot clipboard contents; use synthetic text only.
- `tools/clipboard-guard.sh -- <command>` restores the text and removes its folder also when it is
  stopped by Ctrl-C, TERM or HUP (GUARD g51-3 M-2). Only KILL skips that.

## Release frontend build (GUARD g51-3 L-4)

- `npm run build` fails if the bundle contains `console.debug` or the local reject log text
  (`[rf] not run:`); see `apps/desktop/ui/build/no-debug-output.mjs`. Do not remove that plugin.
