import SwiftUI

/// The answer to "Do you trust the files in this folder?" (S6, F17).
public enum TrustDecision: Sendable, Equatable {
    case dontTrust
    case trustAndOpen
}

/// A file in the folder that can change what RF Code runs. The sheet lists every one, as is.
public struct TrustFile: Hashable, Sendable, Identifiable {
    public enum Kind: Sendable {
        case runsCommands
        case settings

        var label: LocalizedStringKey {
            switch self {
            case .runsCommands: "can run commands"
            case .settings: "settings"
            }
        }
    }

    public let path: String
    public let kind: Kind
    public var id: String { path }

    public init(path: String, kind: Kind) {
        self.path = path
        self.kind = kind
    }
}

/// Folder trust sheet (SPEC-r2 §3, CEO-DECISIONS 1). The safe answer is the default: both Return
/// and Esc mean "Don't Trust", so one stray key never trusts a folder. "Trust and Open" is a plain
/// button that needs a click (or Tab and Space).
public struct FolderTrustSheet: View {
    private let folderName: String
    private let files: [TrustFile]
    private let showInFinder: () -> Void
    private let decide: (TrustDecision) -> Void

    public init(
        folderName: String,
        files: [TrustFile],
        showInFinder: @escaping () -> Void,
        decide: @escaping (TrustDecision) -> Void
    ) {
        self.folderName = folderName
        self.files = files
        self.showInFinder = showInFinder
        self.decide = decide
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            Image(systemName: "shield")
                .font(.system(size: 26))
                .foregroundStyle(StatusTone.warn.color)
                .padding(.bottom, 8)
                .accessibilityHidden(true)
            Text("Do you trust the files in “\(folderName)”?")
                .font(.system(size: 15, weight: .bold))
                .foregroundStyle(RFTokens.ink)
                .accessibilityAddTraits(.isHeader)
            Text("This folder has settings that can run programs. RF Code won’t start in it until you trust it.")
                .foregroundStyle(RFTokens.ink2)
                .padding(.top, 4)
            fileList.padding(.vertical, 10)
            Text("Connection settings in this folder are always ignored.")
                .font(.caption)
                .foregroundStyle(RFTokens.ink3)
            buttons.padding(.top, 16)
        }
        .font(.callout)
        .fixedSize(horizontal: false, vertical: true)
        .padding(EdgeInsets(top: 20, leading: 22, bottom: 16, trailing: 22))
        .frame(width: 520)
        .background(RFTokens.work)
        .interactiveDismissDisabled()
    }

    private var fileList: some View {
        VStack(spacing: 0) {
            ForEach(files) { file in
                HStack(spacing: 8) {
                    Image(systemName: "doc")
                        .font(.system(size: 10))
                        .foregroundStyle(RFTokens.ink2)
                        .accessibilityHidden(true)
                    Text(verbatim: file.path)
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(RFTokens.ink)
                        .textSelection(.enabled)
                    Spacer(minLength: 12)
                    Text(file.kind.label)
                        .font(.system(size: 10.5))
                        .foregroundStyle(RFTokens.ink3)
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 5)
                .accessibilityElement(children: .combine)
            }
        }
        .padding(.vertical, 4)
        .background(RFTokens.code, in: .rect(cornerRadius: 8))
        .overlay {
            RoundedRectangle(cornerRadius: 8).strokeBorder(RFTokens.line2, lineWidth: RFTokens.Metric.hairline)
        }
    }

    private var buttons: some View {
        HStack(spacing: 8) {
            Button("Show in Finder", action: showInFinder)
            Spacer()
            Button {
                decide(.dontTrust)
            } label: {
                HStack(spacing: 6) {
                    Text("Don’t Trust")
                    KeyHint(KeyHint.escape)
                }
            }
            .buttonStyle(.borderedProminent)
            .keyboardShortcut(.defaultAction)
            Button("Trust and Open") { decide(.trustAndOpen) }
        }
        .controlSize(.large)
        .background {
            // Esc is also "Don't Trust". A button can carry one shortcut only, so the cancel
            // action lives on a second, invisible button with the same action.
            Button("Don’t Trust") { decide(.dontTrust) }
                .keyboardShortcut(.cancelAction)
                .opacity(0)
                .allowsHitTesting(false)
                .accessibilityHidden(true)
        }
    }
}
