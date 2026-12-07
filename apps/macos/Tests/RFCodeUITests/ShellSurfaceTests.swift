import Foundation
import SwiftUI
import Testing
@testable import RFCodeUI

/// Redesign A PR 3 (L3·L4) and GUARD #120 LOW-1·LOW-2. No window: values and source text only.
@Suite struct ShellSurfaceTests {
    private func source(_ file: String) throws -> String {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Sources/RFCodeUI/\(file)").standardizedFileURL
        return try String(contentsOf: url, encoding: .utf8)
    }

    /// LOW-1: the sidebar column is 220–248–340 and the view uses these tokens, not literals.
    @Test func sidebarWidthRange() throws {
        let m = RFTokens.Metric.self
        #expect(m.sidebarMinWidth == 220 && m.sidebarWidth == 248 && m.sidebarMaxWidth == 340)
        let src = try source("Shell/ShellColumns.swift")
        #expect(src.contains("min: RFTokens.Metric.sidebarMinWidth, ideal: RFTokens.Metric.sidebarWidth"))
        #expect(src.contains("max: RFTokens.Metric.sidebarMaxWidth)"))
    }

    /// LOW-2: the conversation and the diff sit on opaque token surfaces, never `.clear` or glass.
    @Test @MainActor func bodySurfacesAreOpaque() throws {
        #expect(ShellWorkArea.surface == RFTokens.work)
        #expect(ShellInspector.surface == RFTokens.code)
        let columns = try source("Shell/ShellColumns.swift")
        #expect(columns.contains(".background(Self.surface)"))
        let inspector = try source("Shell/ShellInspector.swift")
        #expect(inspector.contains(".background(Self.surface)"))
        let diff = try source("Design/DiffLines.swift")
        #expect(diff.contains(".background(RFTokens.code)"))
        for text in [columns, inspector, diff] {
            #expect(!text.contains("static let surface = Color.clear"))
            #expect(!text.contains(".glassEffect("))
        }
    }

    /// L3: 420–480–640 pt; it folds below sidebar + conversation minimum + inspector minimum = 1148 pt.
    @Test func inspectorWidths() throws {
        let m = RFTokens.Metric.self
        #expect(m.inspectorMinWidth == 420 && m.inspectorWidth == 480 && m.inspectorMaxWidth == 640)
        #expect(m.inspectorFoldWidth == 1148)
        #expect(m.windowMinWidth == 960)
        #expect(m.sidebarWidth + m.workMinWidth <= m.windowMinWidth)
        let src = try source("Shell/ShellInspector.swift")
        #expect(src.contains("min: RFTokens.Metric.inspectorMinWidth, ideal: RFTokens.Metric.inspectorWidth"))
        #expect(src.contains("max: RFTokens.Metric.inspectorMaxWidth)"))
    }

    @Test func inspectorIsOnByDefaultAndFoldsWhenNarrow() {
        var p = InspectorPresentation()
        #expect(p.isShown)
        p.windowWidth = 1147
        #expect(!p.isShown && p.wanted)
        p.systemSet(true)         // no room: ignored
        #expect(!p.isShown)
        p.windowWidth = 1148      // wide again: comes back
        #expect(p.isShown)
    }

    /// Asking to show while folded does not change the choice: a hidden inspector stays hidden when it widens.
    @Test func showingWhileFoldedIsIgnored() {
        var p = InspectorPresentation(wanted: false, windowWidth: 1000)
        p.systemSet(true)
        p.toggle()                // disabled while folded
        #expect(!p.wanted)
        p.windowWidth = 1400
        #expect(!p.isShown)
    }

    @Test func hidingIsKeptAcrossResizes() {
        var p = InspectorPresentation()
        p.toggle()
        #expect(!p.isShown && !p.wanted)
        p.windowWidth = 900
        p.windowWidth = 1400
        #expect(!p.isShown)
        p.toggle()
        #expect(p.isShown)
    }

    /// GUARD #123 LOW-2: the system writing `false` to the binding (it ran out of room) is not the person's choice.
    @Test func systemFalseNeverClearsWanted() {
        var p = InspectorPresentation(windowWidth: 1000)
        p.systemSet(false)
        #expect(p.wanted)
        p.windowWidth = 1400
        p.systemSet(false)
        #expect(p.wanted && p.isShown)
    }

    /// GUARD #123 LOW-2: folding follows the real sidebar. At 340 pt the inspector needs 1240 pt, so 1148–1239 folds.
    @Test func foldFollowsTheLiveSidebarWidth() {
        var p = InspectorPresentation(windowWidth: 1148, sidebarWidth: 340)
        #expect(p.foldWidth == 1240)
        for width: CGFloat in [1148, 1200, 1239] {
            p.windowWidth = width
            #expect(!p.isShown && !p.fits, "\(width)")
        }
        p.windowWidth = 1240
        #expect(p.isShown)
        p.sidebarWidth = 0       // sidebar hidden: 900 pt is enough
        p.windowWidth = 900
        #expect(p.isShown)
    }

    @Test func hiddenSidebarCountsAsZero() {
        var p = InspectorPresentation()
        p.sidebarChanged(.detailOnly, measured: 300)
        #expect(p.sidebarWidth == 0)
        p.sidebarChanged(.all, measured: 300)
        #expect(p.sidebarWidth == 300)
        p.sidebarChanged(.doubleColumn, measured: 260)
        #expect(p.sidebarWidth == 260)
    }

    /// GUARD #125 LOW-2: the sidebar and window widths actually reach the fold state.
    @Test func sidebarAndWindowWidthsAreWired() throws {
        let window = try source("MainWindowView.swift")
        let columns = try source("Shell/ShellColumns.swift")
        #expect(columns.contains(".reportingWidth(onWidth)"))
        #expect(window.contains("selection: $selection) { sidebarWidth = $0 }"))
        #expect(window.contains(".reportingWidth { inspector.windowWidth = $0 }"))
        #expect(window.contains(".onChange(of: sidebarWidth, initial: true) { inspector.sidebarChanged(columns, measured: sidebarWidth) }"))
        #expect(window.contains(".onChange(of: columns) { inspector.sidebarChanged(columns, measured: sidebarWidth) }"))
    }

    /// GUARD #125 LOW-3: New Session (S6) and Terminal (S7) stay off; Changes follows the fold.
    @Test func toolbarButtonsEnabledState() throws {
        #expect(!ShellToolbarItem.newSession.isEnabled(inspectorFits: true))
        #expect(!ShellToolbarItem.terminal.isEnabled(inspectorFits: true))
        #expect(ShellToolbarItem.changes.isEnabled(inspectorFits: true))
        #expect(!ShellToolbarItem.changes.isEnabled(inspectorFits: false))
        let window = try source("MainWindowView.swift")
        for item in ["newSession", "terminal", "changes"] {
            #expect(window.contains(".disabled(!ShellToolbarItem.\(item).isEnabled(inspectorFits: inspector.fits))"), "\(item)")
        }
    }

    /// GUARD #123 LOW-1: the window's minimum width comes from the token, not a literal.
    @Test func windowMinWidthUsesTheToken() throws {
        let window = try source("MainWindowView.swift")
        #expect(window.contains(".frame(minWidth: RFTokens.Metric.windowMinWidth,"))
        #expect(window.components(separatedBy: ".frame(minWidth:").count == 2)
    }

    /// L6: sidebar toggle (system) + New Session on the left; Terminal, Changes on the right; no Settings button.
    @Test func toolbarLayout() throws {
        let window = try source("MainWindowView.swift")
        #expect(window.contains("ToolbarItem(placement: .navigation)"))
        let terminal = try #require(window.range(of: "Label(\"Terminal\""))
        let changes = try #require(window.range(of: "Label(\"Changes\""))
        #expect(terminal.lowerBound < changes.lowerBound)
        #expect(!window.contains("SettingsLink"))
        #expect(try source("Shell/ShellColumns.swift").contains("SettingsLink"))
        #expect(!AppCommand.newSession.isEnabled)   // S6 turns it on
    }

    /// GUARD #89 LOW-3, #125 LOW-1: the bar names what it allows; Esc denies and ↩ allows once, only inside the bar,
    /// which is drawn only while a request waits.
    @Test @MainActor func approvalShowsTheTargetAndKeys() throws {
        #expect(ApprovalRequest(kind: .editFile, target: "a.swift").titleKey == "Edit File")
        #expect(ApprovalRequest(kind: .runCommand, target: "ls").titleKey == "Run Command")
        #expect(ApprovalBar.denyKey == .cancelAction)
        #expect(ApprovalBar.allowKey == .defaultAction)
        let bar = try source("Shell/ApprovalBar.swift")
        #expect(bar.contains("Text(verbatim: request.target)"))
        #expect(bar.contains("Button(\"Deny\", action: onDeny).buttonStyle(.glass)\n                        .keyboardShortcut(Self.shortcut(.deny, composerFocused: composerFocused))"))
        #expect(bar.contains("Button(\"Allow Once\", action: onAllowOnce).buttonStyle(.glassProminent)\n                        .keyboardShortcut(Self.shortcut(.allowOnce, composerFocused: composerFocused))"))
        #expect(bar.components(separatedBy: ".keyboardShortcut(").count == 3)
        #expect(bar.contains("    var body: some View {\n        if let request {"))
        #expect(bar.contains("GlassEffectContainer") && bar.contains(".glassProminent"))
    }

    @Test @MainActor func tabFallsBackToTheFirstFile() {
        let files = [ChangedFile(path: "a/One.swift", diff: ""), ChangedFile(path: "Two.rs", diff: "")]
        #expect(ShellInspector.current(files, selected: nil)?.path == "a/One.swift")
        #expect(ShellInspector.current(files, selected: "Two.rs")?.path == "Two.rs")
        #expect(ShellInspector.current(files, selected: "gone")?.path == "a/One.swift")
        #expect(ShellInspector.current([], selected: nil) == nil)
        #expect(files[0].name == "One.swift")
    }

    /// L4: the status bar is attached once, in the window under the detail and the inspector.
    @Test func statusBarSpansConversationAndInspector() throws {
        let window = try source("MainWindowView.swift")
        let columns = try source("Shell/ShellColumns.swift")
        #expect(window.components(separatedBy: "ShellStatusBar(connection:").count == 2)
        #expect(!columns.contains("ShellStatusBar(connection: connection) }"))
        let inspectorAt = try #require(window.range(of: ".inspector(isPresented:"))
        let barAt = try #require(window.range(of: "ShellStatusBar(connection:"))
        #expect(inspectorAt.lowerBound < barAt.lowerBound)
    }

    /// SWIFT draft in the -ㅂ니다 style and fixed terms; PIXEL review pending.
    static let approvalKorean = ["Edit File": "파일 수정", "Run Command": "명령 실행", "Copy": "복사", "Deny": "거절",
                                 "Allow Once": "한 번 허용", "Terminal": "터미널"]

    static let inspectorKorean = ["Toggle Inspector": "검사기 보기/가리기", "Changes": "변경",
                                  "Toggle Inspector (⌥⌘I)": "검사기 보기/가리기 (⌥⌘I)", "No Changes": "변경 없음"]

    @Test func inspectorKoreanIsPinned() throws {
        #expect(Set(Self.inspectorKorean.keys) == Set(InspectorStrings.keys))
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let strings = try #require(root["strings"] as? [String: Any])
        for (en, ko) in Self.inspectorKorean.merging(Self.approvalKorean, uniquingKeysWith: { a, _ in a }) {
            let unit = ((((strings[en] as? [String: Any])?["localizations"] as? [String: Any])?["ko"]
                as? [String: Any])?["stringUnit"] as? [String: Any])
            #expect(unit?["value"] as? String == ko, "\(en)")
        }
    }
}
