//! The macOS menu bar (design v0.1 §4). Rebuilt whenever a menu title or check mark changes, so the
//! View menu always names what the sidebar toggle will do.

use gpui::{App, Menu, MenuItem, OsAction, SystemMenuType};

use crate::app_view::{APP_NAME, CloseWindow, FocusComposer, OpenSettings, Quit, StopTurn, ToggleSidebar};
use crate::composer_view::{Copy, Cut, Paste, SelectAll};

pub fn set(cx: &mut App, sidebar_open: bool) {
    let sidebar = if sidebar_open { "Hide Sidebar" } else { "Show Sidebar" };
    cx.set_menus([
        Menu::new(APP_NAME).items([
            // Settings arrive in a later version; the item is shown, disabled (ATLAS G3 work order).
            MenuItem::action("Settings…", OpenSettings).disabled(true),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit RF Code", Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::separator(),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([MenuItem::action(sidebar, ToggleSidebar)]),
        Menu::new("Conversation").items([
            MenuItem::action("Focus Message Field", FocusComposer),
            MenuItem::action("Stop Response", StopTurn),
        ]),
        Menu::new("Window").items([MenuItem::action("Close Window", CloseWindow)]),
    ]);
}
