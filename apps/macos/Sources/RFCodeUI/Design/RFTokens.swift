import AppKit
import SwiftUI

/// Design tokens for the opaque work layer (SPEC.md v2 §1–2, SPEC-r2 §1, redesign A §2:
/// docs/design/redesign-a/README.md — neutral charcoal dark surfaces, green/orange diff).
///
/// Glass is not a token: the sidebar, the unified toolbar and floating controls use the system's
/// macOS 27 Liquid Glass (NavigationSplitView, `.glass`/`.glassProminent`). Everything here is an
/// opaque surface, a 1 px line, ink, selection, status, or diff color, so code and diffs never sit
/// on a translucent background.
///
/// Accent is also not a token: the one default button per screen uses the user's system accent
/// (and the focus ring stays the system's), instead of the mockup's fixed blue.
public enum RFTokens {
    // MARK: Surfaces — three opaque steps, darkest to lightest in dark mode.

    /// Middle column (sessions, files, changes).
    public static let panel = adaptive(light: 0xF7F7F8, dark: 0x1C1C1C)
    /// Work area: thread, composer surroundings, status bar.
    public static let work = adaptive(light: 0xFFFFFF, dark: 0x181818)
    /// Raised blocks inside the work area: tool cards, approval cards, the composer box.
    public static let raise = adaptive(light: 0xFFFFFF, dark: 0x222222)
    /// Monospaced bodies: code, diffs, command output.
    public static let code = adaptive(light: 0xF8F8F9, dark: 0x141414)

    // MARK: Ink — primary, secondary, tertiary text.

    public static let ink = adaptive(light: 0x1D1D1F, dark: 0xECECEE)
    public static let ink2 = adaptive(light: 0x55555C, dark: 0xB4B4BA)
    /// Placeholder text only. At least 4.5:1 on every surface, including the composer on `raise`
    /// (GUARD #89 LOW-1: the redesign value #7E7E86 was 3.95:1 there; light #8A8A90 was 3.21–3.43:1).
    public static let ink3 = adaptive(light: 0x717177, dark: 0x888890)

    // MARK: Lines and selection — separation by 1 px lines and faint fills only, no shadows.

    public static let line = adaptive(light: (0x000000, 0.075), dark: (0xFFFFFF, 0.07))
    public static let line2 = adaptive(light: (0x000000, 0.13), dark: (0xFFFFFF, 0.12))
    public static let selection = adaptive(light: (0x000000, 0.05), dark: (0xFFFFFF, 0.065))
    public static let selectionStrong = adaptive(light: (0x000000, 0.08), dark: (0xFFFFFF, 0.10))

    // MARK: Diff — green adds, orange deletes (no red); rows keep their +/− sign, so color is never alone.

    public static let addBackground = adaptive(light: (0xEAF4EC, 1), dark: (0x68987A, 0.16))
    public static let addInk = adaptive(light: 0x1F6B3A, dark: 0x8CC7A0)
    public static let deleteBackground = adaptive(light: (0xFBEEE3, 1), dark: (0xCD9769, 0.14))
    public static let deleteInk = adaptive(light: 0x9A4A12, dark: 0xE3A877)

    // MARK: Syntax — five colors for code text (docs/design/redesign-a/syntax.md §1). Everything else is `ink`.
    // Light values are darkened from the mockup to reach 4.6:1 on every light surface; dark keeps the mockup
    // except comment (#68987A → #6B9A7D, 4.50:1 on a delete row). Inside diff rows, code text uses these and
    // `ink` only; addInk/deleteInk stay on the +/− sign and counts (§3).

    public static let syntaxKeyword = adaptive(light: 0x945F31, dark: 0xCD9769)
    public static let syntaxString = adaptive(light: 0x846731, dark: 0xC6A567)
    public static let syntaxFunction = adaptive(light: 0x944CB5, dark: 0xB888CE)
    public static let syntaxType = adaptive(light: 0x546B9B, dark: 0x8698BD)
    /// Always paired with italics, so comments differ by more than color.
    public static let syntaxComment = adaptive(light: 0x4F745D, dark: 0x6B9A7D)

    // MARK: Metrics (points)

    public enum Metric {
        public static let hairline: CGFloat = 1
        public static let statusDot: CGFloat = 6
        /// L5: room for two-line session titles under the project (redesign-a README §5).
        public static let sidebarWidth: CGFloat = 248
        public static let sidebarMinWidth: CGFloat = 220
        public static let sidebarMaxWidth: CGFloat = 340
        public static let workMinWidth: CGFloat = 480
        /// L3: the changes inspector (redesign-a README §5).
        public static let inspectorMinWidth: CGFloat = 420
        public static let inspectorWidth: CGFloat = 480
        public static let inspectorMaxWidth: CGFloat = 640
        /// Below this window width the inspector folds away: sidebar + conversation minimum + inspector minimum.
        public static let inspectorFoldWidth: CGFloat = sidebarWidth + workMinWidth + inspectorMinWidth
        /// The window can still shrink to 960 pt; the inspector is folded there.
        public static let windowMinWidth: CGFloat = 960
        /// Title bar on top of the middle column and the work area.
        public static let columnBarHeight: CGFloat = 44
        public static let statusBarHeight: CGFloat = 24
        /// The thread is centered and never wider than this.
        public static let threadMaxWidth: CGFloat = 820
        public static let composerCornerRadius: CGFloat = 10
    }

    // MARK: Building blocks

    static func adaptive(light: Int, dark: Int) -> Color {
        adaptive(light: (light, 1), dark: (dark, 1))
    }

    static func adaptive(light: (rgb: Int, alpha: CGFloat), dark: (rgb: Int, alpha: CGFloat)) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            let (rgb, alpha) = isDark ? dark : light
            return srgb(rgb, alpha)
        })
    }

    static func srgb(_ rgb: Int, _ alpha: CGFloat) -> NSColor {
        NSColor(srgbRed: CGFloat((rgb >> 16) & 0xFF) / 255,
                green: CGFloat((rgb >> 8) & 0xFF) / 255,
                blue: CGFloat(rgb & 0xFF) / 255,
                alpha: alpha)
    }
}
