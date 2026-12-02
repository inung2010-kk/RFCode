import AppKit
import SwiftUI
import Testing
@testable import RFCodeUI

/// Tokens resolve to the r2/index.html values in each appearance.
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
        #expect(try rgba(RFTokens.work, dark: true) == [0x1C, 0x1C, 0x1E, 1000])
        #expect(try rgba(RFTokens.panel, dark: true) == [0x20, 0x20, 0x22, 1000])
        #expect(try rgba(RFTokens.ink, dark: false) == [0x1D, 0x1D, 0x1F, 1000])
        #expect(try rgba(RFTokens.ink3, dark: true) == [0x7E, 0x7E, 0x86, 1000])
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
