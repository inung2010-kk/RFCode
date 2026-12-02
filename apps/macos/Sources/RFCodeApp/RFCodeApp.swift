import SwiftUI
import RFCodeUI

@main
struct RFCodeApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    var body: some Scene {
        WindowGroup {
            MainWindowView(project: Self.initialProject)
        }
        .defaultSize(width: 960, height: 640)
        .windowToolbarStyle(.unified)
        .commands { RFCodeCommands() }

        Settings {
            SettingsView()
        }
    }

    /// Always `.noProject` until S7 opens folders. DEBUG builds accept `--rf-ui-state no-sessions`
    /// for screenshot checks with a placeholder folder name (no files are read).
    private static var initialProject: ProjectState {
        #if DEBUG
        let arguments = ProcessInfo.processInfo.arguments
        if let index = arguments.firstIndex(of: "--rf-ui-state"), arguments.indices.contains(index + 1),
           arguments[index + 1] == "no-sessions" {
            return .noSessions(folderName: "sample-project")
        }
        #endif
        return .noProject
    }
}
