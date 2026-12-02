import AppKit
import SwiftUI
import Testing
@testable import RFCodeUI

/// R-D4: folder trust sheet keys (CEO-DECISIONS 1), key hints, lock rows (CEO-DECISIONS 3),
/// sidebar shortcut (CEO-DECISIONS 2).
@MainActor @Suite struct FolderTrustSheetTests {
    final class Log { var decisions: [TrustDecision] = []; var finder = 0 }

    private let files = [
        TrustFile(path: ".rf/commands/setup.json", kind: .runsCommands),
        TrustFile(path: ".rf/agent.json", kind: .settings),
    ]

    /// Hosts the sheet in a real window so key equivalents go through AppKit the way they do
    /// in the app.
    private func window(_ log: Log) -> NSWindow {
        let sheet = FolderTrustSheet(
            folderName: "road-verify",
            files: files,
            showInFinder: { log.finder += 1 },
            decide: { log.decisions.append($0) }
        )
        let window = NSWindow(contentRect: CGRect(x: 0, y: 0, width: 520, height: 320), styleMask: [.titled], backing: .buffered, defer: false)
        window.isReleasedWhenClosed = false
        window.contentView = NSHostingView(rootView: sheet)
        window.contentView?.layoutSubtreeIfNeeded()
        return window
    }

    private func press(_ characters: String, keyCode: UInt16, in window: NSWindow) -> Bool {
        let event = NSEvent.keyEvent(
            with: .keyDown, location: .zero, modifierFlags: [], timestamp: 0,
            windowNumber: window.windowNumber, context: nil,
            characters: characters, charactersIgnoringModifiers: characters,
            isARepeat: false, keyCode: keyCode
        )!
        return window.performKeyEquivalent(with: event)
    }

    @Test func returnMeansDontTrust() {
        let log = Log()
        let window = window(log)
        #expect(press("\r", keyCode: 36, in: window))
        #expect(log.decisions == [.dontTrust])
        window.close()
    }

    @Test func escapeMeansDontTrust() {
        let log = Log()
        let window = window(log)
        #expect(press("\u{1B}", keyCode: 53, in: window))
        #expect(log.decisions == [.dontTrust])
        window.close()
    }

    /// No plain key trusts the folder.
    @Test func otherKeysDoNothing() {
        let log = Log()
        let window = window(log)
        _ = press("t", keyCode: 17, in: window)
        _ = press(" ", keyCode: 49, in: window)
        #expect(!log.decisions.contains(.trustAndOpen))
        window.close()
    }

    @Test func sheetFitsTheDesignWidth() {
        let window = window(Log())
        let size = window.contentView!.fittingSize
        #expect(size.width == 520)
        #expect(size.height > 200 && size.height < 400, "height \(size.height)")
        window.close()
    }

    @Test func keyHintsUseMenuNotation() {
        #expect(KeyHint.escape == "esc")
        #expect(KeyHint.returnKey == "↩")
        #expect(AppCommand.openFolder.shortcut.description == "⌘O")
    }

    /// CEO-DECISIONS 2: the sidebar keeps the macOS standard ⌃⌘S (not the PRD draft's ⌥⌘S).
    @Test func sidebarShortcutIsControlCommandS() {
        #expect(AppCommand.systemShortcuts["Toggle Sidebar"]?.description == "⌃⌘S")
    }

    /// The lock row has no control a user could flip.
    @Test func lockedRowHasNoSwitch() {
        let host = NSHostingView(rootView: LockedSettingRow("Shell commands", detail: "Unless a saved rule below matches.").frame(width: 400))
        host.frame = CGRect(origin: .zero, size: host.fittingSize)
        host.layoutSubtreeIfNeeded()
        func controls(_ view: NSView) -> [NSView] {
            view.subviews.flatMap { ($0 is NSControl ? [$0] : []) + controls($0) }
        }
        #expect(controls(host).isEmpty)
        #expect(host.fittingSize.height < 60)
    }
}
