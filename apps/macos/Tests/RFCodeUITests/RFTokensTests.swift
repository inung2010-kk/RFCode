import AppKit
import SwiftUI
import Testing
@testable import RFCodeUI

/// Tokens resolve to the redesign A values (docs/design/redesign-a/README.md §2) in each appearance.
@Suite struct RFTokensTests {
    private func rgba(_ color: Color, dark: Bool) throws -> [Int] {
        let appearance = try #require(NSAppearance(named: dark ? .darkAqua : .aqua))
        var out: [Int] = []
        appearance.performAsCurrentDrawingAppearance {
            let c = NSColor(color).usingColorSpace(.sRGB)!
            out = [c.redComponent, c.greenComponent, c.blueComponent].map { Int(($0 * 255).rounded()) }
                + [Int((c.alphaComponent * 1000).rounded())]
        }
        return out
    }

    @Test func surfacesAndInkMatchTheMockup() throws {
        #expect(try rgba(RFTokens.work, dark: false) == [255, 255, 255, 1000])
        #expect(try rgba(RFTokens.work, dark: true) == [0x18, 0x18, 0x18, 1000])
        #expect(try rgba(RFTokens.panel, dark: true) == [0x1C, 0x1C, 0x1C, 1000])
        #expect(try rgba(RFTokens.raise, dark: true) == [0x22, 0x22, 0x22, 1000])
        #expect(try rgba(RFTokens.code, dark: true) == [0x14, 0x14, 0x14, 1000])
        #expect(try rgba(RFTokens.ink, dark: false) == [0x1D, 0x1D, 0x1F, 1000])
        #expect(try rgba(RFTokens.ink3, dark: true) == [0x88, 0x88, 0x90, 1000])
        #expect(try rgba(RFTokens.ink3, dark: false) == [0x71, 0x71, 0x77, 1000])
    }

    @Test func diffIsGreenAndOrange() throws {
        #expect(try rgba(RFTokens.addBackground, dark: false) == [0xEA, 0xF4, 0xEC, 1000])
        #expect(try rgba(RFTokens.addBackground, dark: true) == [0x68, 0x98, 0x7A, 160])
        #expect(try rgba(RFTokens.addInk, dark: true) == [0x8C, 0xC7, 0xA0, 1000])
        #expect(try rgba(RFTokens.deleteBackground, dark: true) == [0xCD, 0x97, 0x69, 140])
        #expect(try rgba(RFTokens.deleteInk, dark: false) == [0x9A, 0x4A, 0x12, 1000])
        #expect(try rgba(RFTokens.deleteInk, dark: true) == [0xE3, 0xA8, 0x77, 1000])
    }

    // MARK: Contrast (WCAG 2.x relative luminance), computed from the resolved tokens, not from literals.

    private func luminance(_ rgb: [Double]) -> Double {
        let lin = rgb.map { $0 <= 0.04045 ? $0 / 12.92 : pow(($0 + 0.055) / 1.055, 2.4) }
        return 0.2126 * lin[0] + 0.7152 * lin[1] + 0.0722 * lin[2]
    }

    /// `fg` over `bg`, with a translucent `tint` (diff row fill) composited onto `bg` first.
    private func contrast(_ fg: Color, on bg: Color, tint: Color? = nil, dark: Bool) throws -> Double {
        let f = try rgba(fg, dark: dark), b = try rgba(bg, dark: dark)
        var back = b[0..<3].map { Double($0) / 255 }
        if let tint {
            let t = try rgba(tint, dark: dark), a = Double(t[3]) / 1000
            back = (0..<3).map { Double(t[$0]) / 255 * a + back[$0] * (1 - a) }
        }
        let l1 = luminance(f[0..<3].map { Double($0) / 255 }), l2 = luminance(back)
        return (max(l1, l2) + 0.05) / (min(l1, l2) + 0.05)
    }

    private static let surfaces = [("work", RFTokens.work), ("panel", RFTokens.panel), ("raise", RFTokens.raise),
                                   ("code", RFTokens.code)]

    /// GUARD #89 LOW-1: every text ink, including the placeholder ink3, reads at 4.5:1 or more on every surface
    /// (the composer placeholder sits on `raise`), in both appearances.
    @Test(arguments: [false, true]) func inkReadsOnEverySurface(dark: Bool) throws {
        for (ink, color) in [("ink", RFTokens.ink), ("ink2", RFTokens.ink2), ("ink3", RFTokens.ink3)] {
            for (surface, bg) in Self.surfaces {
                let ratio = try contrast(color, on: bg, dark: dark)
                #expect(ratio >= 4.5, "\(ink) on \(surface) \(dark ? "dark" : "light"): \(ratio)")
            }
        }
    }

    /// Diff text on its own row fill over the `code` background (README §2).
    @Test(arguments: [false, true]) func diffInkReadsOnItsRow(dark: Bool) throws {
        for (ink, tint) in [(RFTokens.addInk, RFTokens.addBackground), (RFTokens.deleteInk, RFTokens.deleteBackground)] {
            let ratio = try contrast(ink, on: RFTokens.code, tint: tint, dark: dark)
            #expect(ratio >= 4.5, "\(dark ? "dark" : "light"): \(ratio)")
        }
    }

    /// The charcoal surfaces are neutral (no blue cast against the glass sidebar) and keep their order.
    @Test func darkSurfacesAreNeutralAndOrdered() throws {
        let steps = try [RFTokens.code, RFTokens.work, RFTokens.panel, RFTokens.raise].map { try rgba($0, dark: true) }
        for s in steps { #expect(s[0] == s[1] && s[1] == s[2]) }
        #expect(steps.map { $0[0] } == steps.map { $0[0] }.sorted() && Set(steps.map { $0[0] }).count == 4)
    }

    @Test func linesAreFaintAndFlipWithTheAppearance() throws {
        #expect(try rgba(RFTokens.line, dark: false) == [0, 0, 0, 75])
        #expect(try rgba(RFTokens.line, dark: true) == [255, 255, 255, 70])
        #expect(try rgba(RFTokens.selection, dark: true) == [255, 255, 255, 65])
    }

    @Test func statusTonesDifferPerAppearance() throws {
        #expect(try rgba(StatusTone.ok.color, dark: false) == [0x1F, 0x88, 0x3D, 1000])
        #expect(try rgba(StatusTone.warn.color, dark: true) == [0xD9, 0xA4, 0x41, 1000])
        #expect(try rgba(StatusTone.error.color, dark: false) == [0xCF, 0x22, 0x2E, 1000])
        let tones = try StatusTone.allCases.map { try rgba($0.color, dark: true) }
        #expect(Set(tones.map { $0.description }).count == 3)
    }
}
