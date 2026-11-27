# RF Code for macOS

SwiftUI app, macOS 14+, Swift 6 language mode, no external Swift packages.

- `Sources/RFEngineKit` — engine transport (S2). Foundation/Darwin only.
- `Sources/RFCodeUI` — windows, menus, settings.
- `Sources/RFCodeApp` — `@main`, AppDelegate (waits for engine shutdown on quit).
- `Resources/Localizable.xcstrings` — String Catalog (English source; translations later).

```sh
swift test
scripts/build-app.sh        # -> build/RF Code.app (ad-hoc signed, no engine yet)
```
