import AppKit
import SwiftUI

/// Design tokens for the opaque work layer (SPEC.md v2 §1–2, SPEC-r2 §1; values from r2/index.html).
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
    public static let panel = adaptive(light: 0xF7F7F8, dark: 0x202022)
    /// Work area: thread, composer surroundings, status bar.
    public static let work = adaptive(light: 0xFFFFFF, dark: 0x1C1C1E)
    /// Raised blocks inside the work area: tool cards, approval cards, the composer box.
    public static let raise = adaptive(light: 0xFFFFFF, dark: 0x262628)
    /// Monospaced bodies: code, diffs, command output.
    public static let code = adaptive(light: 0xF8F8F9, dark: 0x18181A)

    // MARK: Ink — primary, secondary, tertiary text.

    public static let ink = adaptive(light: 0x1D1D1F, dark: 0xECECEE)
    public static let ink2 = adaptive(light: 0x55555C, dark: 0xB4B4BA)
    public static let ink3 = adaptive(light: 0x8A8A90, dark: 0x7E7E86)

    // MARK: Lines and selection — separation by 1 px lines and faint fills only, no shadows.

    public static let line = adaptive(light: (0x000000, 0.075), dark: (0xFFFFFF, 0.07))
    public static let line2 = adaptive(light: (0x000000, 0.13), dark: (0xFFFFFF, 0.12))
    public static let selection = adaptive(light: (0x000000, 0.05), dark: (0xFFFFFF, 0.065))
    public static let selectionStrong = adaptive(light: (0x000000, 0.08), dark: (0xFFFFFF, 0.10))

    // MARK: Diff

    public static let addBackground = adaptive(light: (0xE9F6EC, 1), dark: (0x3FB950, 0.12))
    public static let addInk = adaptive(light: 0x1A6B2C, dark: 0x8FDC9C)
    public static let deleteBackground = adaptive(light: (0xFDEEEE, 1), dark: (0xF0645A, 0.12))
    public static let deleteInk = adaptive(light: 0xA11A1A, dark: 0xFFA39B)

    // MARK: Metrics (points)

    public enum Metric {
        public static let hairline: CGFloat = 1
        public static let statusDot: CGFloat = 6
        public static let sidebarWidth: CGFloat = 232
        public static let middleMinWidth: CGFloat = 240
        public static let middleWidth: CGFloat = 300
        public static let workMinWidth: CGFloat = 480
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
