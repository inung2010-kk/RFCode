//! The macOS menu bar (design v0.1 §4). Rebuilt whenever a menu title or check mark changes, so the
//! View menu always names what the sidebar toggle will do.

use gpui::{App, Menu, MenuItem, OsAction, SystemMenuType};

use crate::app_view::{
    APP_NAME, CloseWindow, DeleteConversation, FocusComposer, NewConversation, NextConversation, OpenFolder,
    OpenSettings, PreviousConversation, Quit, StopTurn, ToggleSidebar, ToggleTranslucency,
};
use crate::composer_view::{Copy, Cut, Paste, SelectAll};

/// What the menus show: titles and check marks that follow the window.
#[derive(Clone, Copy, Debug)]
pub struct MenuState {
    pub sidebar_open: bool,
    /// The user's View › Translucent Window choice.
    pub translucent: bool,
    /// False while Reduce transparency / Increase contrast is on or the window is in full screen:
    /// the item is then disabled (the window is opaque whatever the choice).
    pub translucency_allowed: bool,
}

pub fn set(cx: &mut App, state: MenuState) {
    let sidebar = if state.sidebar_open { "Hide Sidebar" } else { "Show Sidebar" };
    cx.set_menus([
        Menu::new(APP_NAME).items([
            MenuItem::action("Settings…", OpenSettings),
            MenuItem::separator(),
            MenuItem::os_submenu("Services", SystemMenuType::Services),
            MenuItem::separator(),
            MenuItem::action("Quit RF Code", Quit),
        ]),
        Menu::new("File")
            .items([MenuItem::action("New Session", NewConversation), MenuItem::action("Open Folder…", OpenFolder)]),
        Menu::new("Edit").items([
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::separator(),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
        Menu::new("View").items([
            MenuItem::action(sidebar, ToggleSidebar),
            MenuItem::separator(),
            MenuItem::action("Translucent Window", ToggleTranslucency)
                .checked(state.translucent && state.translucency_allowed)
                .disabled(!state.translucency_allowed),
        ]),
        Menu::new("Conversation").items([
            MenuItem::action("Focus Message Field", FocusComposer),
            MenuItem::action("Stop Response", StopTurn),
            MenuItem::separator(),
            MenuItem::action("Previous Session", PreviousConversation),
            MenuItem::action("Next Session", NextConversation),
            MenuItem::separator(),
            MenuItem::action("Delete Session…", DeleteConversation),
        ]),
        Menu::new("Window").items([MenuItem::action("Close Window", CloseWindow)]),
    ]);
}
