import Foundation
import SwiftUI
import Testing
@testable import RFCodeUI

/// S6a: the conversation and composer. No window: values, pure functions, and source text only.
@Suite @MainActor struct ConversationTests {
    private func source(_ file: String) throws -> String {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Sources/RFCodeUI/\(file)").standardizedFileURL
        return try String(contentsOf: url, encoding: .utf8)
    }

    // MARK: Keys (README §6 S6 merge rule, ATLAS 12-08: every combination)

    /// focus, approval waiting, streaming → outcome for ↩, ⇧↩, Esc, ⌘.
    static let table: [(Bool, Bool, Bool, [KeyOutcome])] = [
        (true, false, false, [.send, .pass, .pass, .pass]),
        (true, false, true, [.swallow, .pass, .pass, .stop]),
        (true, true, false, [.swallow, .pass, .pass, .stop]),
        (true, true, true, [.swallow, .pass, .pass, .stop]),
        (false, false, false, [.pass, .pass, .pass, .pass]),
        (false, false, true, [.pass, .pass, .pass, .stop]),
        (false, true, false, [.allowOnce, .pass, .deny, .stop]),
        (false, true, true, [.allowOnce, .pass, .deny, .stop]),
    ]

    @Test func everyKeyCombination() {
        let keys: [ConversationKey] = [.returnKey, .shiftReturn, .escape, .commandPeriod]
        #expect(Self.table.count == 8 && Set(keys) == Set(ConversationKey.allCases))
        for (focused, waiting, streaming, outcomes) in Self.table {
            for (key, expected) in zip(keys, outcomes) {
                let got = ConversationKeys.route(key, composerFocused: focused, awaitingApproval: waiting, streaming: streaming)
                #expect(got == expected, "\(key) focused=\(focused) waiting=\(waiting) streaming=\(streaming)")
            }
        }
    }

    /// A waiting request can't take the composer's ↩ or Esc: the bar's keys are off while the composer has focus.
    @Test func approvalKeysOffWhileComposerFocused() {
        #expect(ApprovalBar.shortcut(.allowOnce, composerFocused: true) == nil)
        #expect(ApprovalBar.shortcut(.deny, composerFocused: true) == nil)
        #expect(ApprovalBar.shortcut(.allowOnce, composerFocused: false) == .defaultAction)
        #expect(ApprovalBar.shortcut(.deny, composerFocused: false) == .cancelAction)
    }

    /// The bar binds its keys only through `shortcut`, and its buttons stay clickable and labelled for VoiceOver
    /// when the keys are off (ATLAS 12-08).
    @Test func approvalButtonsStayClickableAndLabelled() throws {
        let bar = try source("Shell/ApprovalBar.swift")
        #expect(bar.contains(".keyboardShortcut(Self.shortcut(.deny, composerFocused: composerFocused))"))
        #expect(bar.contains(".keyboardShortcut(Self.shortcut(.allowOnce, composerFocused: composerFocused))"))
        #expect(!bar.contains(".keyboardShortcut(Self.denyKey)") && !bar.contains(".keyboardShortcut(Self.allowKey)"))
        #expect(!bar.contains(".disabled(") && !bar.contains("allowsHitTesting(false)"))
        #expect(!bar.contains("accessibilityHidden"))
        for title in ["Button(\"Copy\"", "Button(\"Deny\"", "Button(\"Allow Once\""] { #expect(bar.contains(title)) }
        let window = try source("MainWindowView.swift")
        #expect(window.contains("ApprovalBar(request: approval, composerFocused: conversation.composerFocused)"))
        #expect(try source("Thread/ConversationView.swift").contains("model.composerFocused = composerFocus"))
        let composer = try source("Thread/Composer.swift")
        #expect(composer.contains("ConversationKeys.route(key, composerFocused: true"))
        #expect(composer.contains(".keyboardShortcut(Self.stopKey)"))
        #expect(Composer.stopKey == KeyboardShortcut(".", modifiers: .command))
    }

    // MARK: Model

    @Test func chunksAppendInOrderToOneReply() {
        let model = ConversationModel()
        model.draft = "Explain this"
        let turn = try! #require(model.send())
        #expect(turn.prompt == "Explain this" && model.draft.isEmpty && model.isStreaming)
        for chunk in ["Hel", "lo", " world"] { model.receive(chunk, turn: turn.turn) }
        #expect(model.messages.map(\.role) == [.user, .agent])
        #expect(model.messages.last?.text == "Hello world")
        model.finish(turn: turn.turn)
        #expect(!model.isStreaming)
    }

    @Test func chunksAfterStopOrForOldTurnsAreDropped() {
        let model = ConversationModel()
        model.draft = "one"
        let first = model.send()!.turn
        model.receive("a", turn: first)
        model.stop()
        model.receive("late", turn: first)
        #expect(model.messages.last?.text == "a" && !model.isStreaming)
        model.draft = "two"
        let second = model.send()!.turn
        model.receive("old", turn: first)
        model.finish(turn: first)
        #expect(model.isStreaming && model.messages.last?.role == .user)
        model.receive("new", turn: second)
        #expect(model.messages.last?.text == "new" && model.messages.count == 4)
    }

    @Test func blankDraftsAndDraftsWhileStreamingDontSend() {
        let model = ConversationModel()
        for blank in ["", "   ", "\n\t \n"] {
            model.draft = blank
            #expect(!model.canSend && model.send() == nil)
        }
        model.draft = "go"
        _ = model.send()
        model.draft = "again"
        #expect(!model.canSend && model.send() == nil && model.messages.count == 1)
    }

    // MARK: Markdown (no web view; links don't open, images don't load)

    @Test func fencesSplitAndAnOpenFenceRunsToTheEnd() {
        let blocks = MarkdownBlock.parse("Intro\n```swift\nlet a = 1\n```\nAfter\n```\nopen")
        #expect(blocks.count == 4)
        #expect(blocks[0] == .prose("Intro"))
        #expect(blocks[1] == .code("let a = 1", language: SyntaxLanguage(tag: "swift")))
        #expect(blocks[2] == .prose("After"))
        #expect(blocks[3] == .code("open", language: SyntaxLanguage(tag: "")))
    }

    @Test func inlineKeepsEmphasisDropsLinksAndImagesAndLeavesHTMLLiteral() {
        let text = MarkdownBlock.inline("**bold** [site](https://example.com) ![pic](https://example.com/a.png) <b>x</b>")
        #expect(text.runs.allSatisfy { $0.link == nil && $0.imageURL == nil })
        #expect(text.runs.contains { $0.inlinePresentationIntent?.contains(.stronglyEmphasized) == true })
        let plain = String(text.characters)
        #expect(plain.contains("site") && plain.contains("<b>x</b>") && !plain.contains("https://"))
        #expect(String(MarkdownBlock.inline("<script>alert(1)</script>").characters) == "<script>alert(1)</script>")
    }

    // MARK: Surfaces (D-OS27: conversation and composer opaque)

    @Test func conversationAndComposerAreOpaque() throws {
        #expect(ConversationView.surface == RFTokens.work)
        #expect(ConversationView.userSurface == RFTokens.raise && Composer.surface == RFTokens.raise)
        let view = try source("Thread/ConversationView.swift")
        #expect(view.contains(".background(Self.surface)") && view.contains(".background(Self.userSurface, in:"))
        #expect(try source("Thread/Composer.swift").contains(".background(Self.surface, in:"))
        let columns = try source("Shell/ShellColumns.swift")
        #expect(columns.contains("ConversationView(model: conversation") && !columns.contains("Color.clear"))
        for file in ["Thread/ConversationView.swift", "Thread/Composer.swift", "Thread/ConversationModel.swift",
                     "Thread/MarkdownBlocks.swift"] {
            let text = try source(file)
            for banned in [".clear", "glass", "Glass", "Material", "#available", "WKWebView", "NSWorkspace", "openURL"] {
                #expect(!text.contains(banned), "\(file): \(banned)")
            }
        }
    }

    @Test func followsTheBottomOnlyNearTheEnd() {
        #expect(ConversationView.isNearBottom(contentHeight: 1000, offsetY: 600, containerHeight: 400))
        #expect(ConversationView.isNearBottom(contentHeight: 1000, offsetY: 577, containerHeight: 400))
        #expect(!ConversationView.isNearBottom(contentHeight: 1000, offsetY: 500, containerHeight: 400))
    }

    // MARK: GUARD #126 LOW-1: reportingWidth really reports

    @Test func reportingWidthBodyReports() throws {
        let inspector = try source("Shell/ShellInspector.swift")
        #expect(inspector.contains("onGeometryChange(for: CGFloat.self) { $0.size.width } action: { action($0) }"))
    }

    // MARK: Strings (ko drafts for PIXEL review)

    static let korean: [String: String] = [
        "Send": "보내기",
        "Message": "메시지",
        "Ask RF Code to change, explain, or run something…": "RF Code에 변경, 설명, 실행을 요청하세요…",
    ]

    @Test func stringsHaveKorean() throws {
        let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../Resources/Localizable.xcstrings").standardizedFileURL
        let root = try #require(try JSONSerialization.jsonObject(with: Data(contentsOf: url)) as? [String: Any])
        let strings = try #require(root["strings"] as? [String: Any])
        #expect(Set(ConversationStrings.keys) == Set(Self.korean.keys))
        for key in ConversationStrings.keys + ["Stop Response"] {
            let entry = strings[key] as? [String: Any]
            let ko = ((entry?["localizations"] as? [String: Any])?["ko"] as? [String: Any])?["stringUnit"] as? [String: Any]
            #expect(ko?["state"] as? String == "translated", "\(key)")
            if let expected = Self.korean[key] { #expect(ko?["value"] as? String == expected, "\(key)") }
        }
    }
}
