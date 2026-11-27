import SwiftUI

/// S1a main window: sidebar + detail, both empty. Sessions and chat arrive in S5–S7.
public struct MainWindowView: View {
    public init() {}

    public var body: some View {
        NavigationSplitView {
            List {}
                .overlay {
                    ContentUnavailableView("No Sessions", systemImage: "bubble.left.and.bubble.right")
                }
                .navigationSplitViewColumnWidth(min: 200, ideal: 240)
        } detail: {
            ContentUnavailableView {
                Label("Open a Folder to Start", systemImage: "folder")
            } description: {
                Text("RF Code works inside a folder you trust.")
            }
        }
        .frame(minWidth: 720, minHeight: 480)
    }
}
