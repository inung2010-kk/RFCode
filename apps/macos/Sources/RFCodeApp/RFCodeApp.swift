import SwiftUI
import RFCodeUI

@main
struct RFCodeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    var body: some Scene {
        WindowGroup {
            MainWindowView()
        }
        .commands { RFCodeCommands() }

        Settings {
            SettingsView()
        }
    }
}
