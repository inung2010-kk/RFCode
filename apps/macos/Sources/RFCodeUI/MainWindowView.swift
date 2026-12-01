import SwiftUI
import OSLog

/// S1a main window: sidebar + detail, both empty. Sessions and chat arrive in S5–S7.
public struct MainWindowView: View {
    private static let logger = Logger(subsystem: "roadfinancial.co.kr.rfcode", category: "Windowing")

    public init() {}

    public var body: some View {
        NavigationSplitView {
            List {}
                .overlay {
                    ContentUnavailableView("No Sessions", systemImage: "bubble.left.and.bubble.right")
                }
                .navigationSplitViewColumnWidth(min: 200, ideal: 240)
                .navigationTitle("Sessions")
        } detail: {
            ContentUnavailableView {
                Label("Open a Folder to Start", systemImage: "folder")
            } description: {
                Text("RF Code works inside a folder you trust.")
            } actions: {
                setupAction
            }
            .navigationTitle("RF Code")
            .toolbar {
                ToolbarItem(placement: .primaryAction) {
                    SettingsLink {
                        Label("Settings…", systemImage: "gearshape")
                    }
                    .help("Open Settings (⌘,)")
                }
            }
        }
        // The system owns the sidebar and toolbar material. Keep the content flat.
        .navigationSplitViewStyle(.balanced)
        .frame(minWidth: 720, minHeight: 480)
        .onAppear { Self.logger.info("Main window appeared") }
    }

    private var setupAction: some View {
        // Native macOS 27 glass adapts to accessibility settings itself.
        // Keep glass on the action layer, without a second material behind it.
        SettingsLink { Label("Settings…", systemImage: "gearshape") }
            .buttonStyle(.glassProminent)
            .buttonBorderShape(.capsule)
            .controlSize(.large)
    }
}
