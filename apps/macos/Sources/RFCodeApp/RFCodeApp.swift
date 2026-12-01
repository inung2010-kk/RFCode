import SwiftUI
import RFCodeUI

@main
struct RFCodeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    var body: some Scene {
        WindowGroup {
            MainWindowView()
        }
        .defaultSize(width: 960, height: 640)
        .windowToolbarStyle(.unified)
        .commands { RFCodeCommands() }

        Settings {
            SettingsView()
        }
    }
}
