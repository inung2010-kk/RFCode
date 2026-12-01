# Native macOS UI

## Design plan

- Archetype: a native sidebar window using `NavigationSplitView` and a separate Settings scene.
- Information architecture: sessions in the sidebar; workspace content in the detail; existing Connection, Models, Permissions, General and About settings tabs.
- Command map: Settings uses Command-comma; the system sidebar command uses Control-Command-S. Folder, session and response commands remain disabled until their underlying features ship.
- Empty states: the main window explains the trusted folder workflow and provides a working Settings action. Settings describes what each unfinished section will provide.
- Feeling: calm and familiar, with semantic colors, system typography and system-owned navigation materials.

## Liquid Glass

The sidebar, toolbar and settings tab chrome use native SwiftUI components without custom fills, blurs or clipping. The app requires macOS 27.0 or newer in both SwiftPM and its signed bundle. The main Settings action uses native `glassProminent` with a capsule shape unconditionally. The system handles accessibility adaptations; there is no legacy button-style fallback. The main window uses a unified system toolbar. Content remains flat; no custom AppKit material bridge is needed.

## Development and verification

This is an existing SwiftPM app, not the snapshot template. `script/build_and_run.sh --verify` builds, signs and validates the development bundle using `apps/macos/scripts/package-app.sh --allow-stub`, then launches it as an app. The bundled stub is for UI development only. Release packaging still requires a real engine.

Run `swift test --package-path apps/macos` for existing command, localization, transport and packaging checks. Review the main window and all five Settings tabs in light and dark appearances with real window captures; flattened view renders cannot validate glass. All modified layouts use system containers and require no custom grid probes.

Unified logs use subsystem `roadfinancial.co.kr.rfcode` with Lifecycle, Windowing and Settings categories. Logs contain lifecycle events and fixed settings tab identifiers only; no credentials, folder paths or document contents. Use `script/build_and_run.sh --telemetry` to observe them.

Debug builds also accept `--rf-ui-appearance light` or `--rf-ui-appearance dark` as launch arguments for process-local appearance checks.

## Initial validation (2026-12-01, before macOS 27 baseline correction)

- Swift 6 debug build, signed development bundle validation and process launch passed.
- Existing tests passed: 40 transport, 13 UI/model/localization, and 14 packaging tests. Real-engine integration and hardening tests were skipped because no real engine binary was supplied.
- Main and all five Settings views were inspected in light and dark appearances: the empty states and descriptions fit without clipping or overlap. Settings actions and tab switching worked; unified logs showed the expected fixed event names.
- Modified system layouts use dimensions on a 4 pt grid. No custom rows or cards were added.
- Some computer-use captures show an inactive window. Layout review is complete, but final active-window glass appearance and Reduce Transparency behavior still need a manual visual check. No system accessibility or appearance preferences were changed.

## macOS 27 baseline validation

- SwiftPM deployment target, bundle minimum version, and bundle verifier now require macOS 27.0. `vtool -show-build` confirms executable `minos 27.0` and `sdk 27.0`; the packaged Info.plist also reports 27.0.
- Native glass is used unconditionally, with a unified toolbar and capsule-shaped glass-prominent action. No earlier-OS style branch remains.
- Build, signature/bundle verification, process launch, and all 10 VerifyBundleTests passed after this correction.
- Main window and all Settings tabs were inspected again in light and dark appearances. Toolbar controls have the native glass surface and empty-state content remains flat, with no clipping or overlap. Main-window captures included an active window; some Settings captures became inactive during computer use.
