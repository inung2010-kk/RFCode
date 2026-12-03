import AppKit
import SwiftUI

/// One connection method as a radio card. The three cards share one width (SPEC-r2 §2). A method that
/// isn't available yet is shown but can't be chosen, with a "Coming Soon" label.
struct MethodCard: View {
    let method: ConnectionMethod
    let isSelected: Bool
    /// S1 shows the longer summary, Settings the short subtitle.
    let detailKey: String
    let choose: () -> Void

    var body: some View {
        Button(action: choose) {
            HStack(alignment: .firstTextBaseline, spacing: 8) {
                Image(systemName: isSelected ? "inset.filled.circle" : "circle")
                    .foregroundStyle(isSelected ? Color.accentColor : RFTokens.ink2)
                VStack(alignment: .leading, spacing: 3) {
                    Text(LocalizedStringKey(method.titleKey)).fontWeight(.semibold)
                    Text(LocalizedStringKey(detailKey))
                        .font(.callout)
                        .foregroundStyle(RFTokens.ink2)
                        .fixedSize(horizontal: false, vertical: true)
                    if !method.isAvailable {
                        Text("Coming Soon")
                            .font(.caption.weight(.medium))
                            .foregroundStyle(RFTokens.ink2)
                            .padding(.top, 2)
                    }
                }
                Spacer(minLength: 0)
            }
            .padding(12)
            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
            .background(RFTokens.raise, in: .rect(cornerRadius: 10))
            .overlay {
                RoundedRectangle(cornerRadius: 10)
                    .strokeBorder(isSelected ? Color.accentColor : RFTokens.line2, lineWidth: isSelected ? 2 : 1)
            }
            .contentShape(.rect(cornerRadius: 10))
        }
        .buttonStyle(.plain)
        .disabled(!method.isAvailable)
        .opacity(method.isAvailable ? 1 : 0.6)
        .help(method.isAvailable ? "" : "Not available until the Claude Code engine passes its release checks.")
        .accessibilityAddTraits(isSelected ? [.isSelected] : [])
    }
}

/// "Continue with ChatGPT": light = black fill with the white Blossom, dark = white fill with the black
/// Blossom. The marks are the approved original SVGs, unmodified; the label stays English in every
/// language (SPEC-r2 §2, CEO 12-01). `action == nil` shows it disabled.
struct ContinueWithChatGPTButton: View {
    @Environment(\.colorScheme) private var colorScheme
    let action: (() -> Void)?

    var body: some View {
        let dark = colorScheme == .dark
        Button { action?() } label: {
            HStack(spacing: 8) {
                if let mark = Self.blossom(dark ? "Black" : "White") {
                    Image(nsImage: mark).resizable().frame(width: 16, height: 16).accessibilityHidden(true)
                }
                Text(verbatim: "Continue with ChatGPT").fontWeight(.semibold)
            }
            .foregroundStyle(dark ? Color.black : Color.white)
            .padding(.horizontal, 14)
            .frame(height: 30)
            .background(dark ? Color.white : Color.black, in: .capsule)
            .contentShape(.capsule)
        }
        .buttonStyle(.plain)
        .disabled(action == nil)
        .opacity(action == nil ? 0.45 : 1)
    }

    /// `Contents/Resources/OAI_OpenAI-Blossom_<variant>.svg` (package-app.sh copies Resources/Brand).
    /// DEBUG builds run from `.build` without a bundle, so they read the source folder instead.
    static func blossom(_ variant: String) -> NSImage? {
        let name = "OAI_OpenAI-Blossom_\(variant)"
        if let url = Bundle.main.url(forResource: name, withExtension: "svg") { return NSImage(contentsOf: url) }
        #if DEBUG
        let source = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
            .appendingPathComponent("../../../Resources/Brand/\(name).svg").standardizedFileURL
        return NSImage(contentsOf: source)
        #else
        return nil
        #endif
    }
}
