//! BUG-G51-2: the real native menu bar, built through Tauri (MockRuntime) on the main thread, must
//! carry the standard Edit menu. Without it WKWebView never receives selectAll:/copy:/paste:/undo:,
//! and ⌘A in the composer did nothing. `harness = false`: muda builds AppKit menus only on the main
//! thread, and the libtest harness runs tests on worker threads.
use tauri::menu::MenuItemKind;

fn title<R: tauri::Runtime>(item: &MenuItemKind<R>) -> String {
    match item {
        MenuItemKind::MenuItem(i) => format!("item:{}", i.text().unwrap()),
        MenuItemKind::Submenu(i) => format!("submenu:{}", i.text().unwrap()),
        MenuItemKind::Predefined(i) => format!("predefined:{}", i.text().unwrap()),
        MenuItemKind::Check(i) => format!("check:{}", i.text().unwrap()),
        MenuItemKind::Icon(i) => format!("icon:{}", i.text().unwrap()),
    }
}

fn submenu<R: tauri::Runtime>(menu: &tauri::menu::Menu<R>, name: &str) -> Vec<String> {
    let items = menu.items().unwrap();
    let found = items
        .iter()
        .find_map(|item| match item {
            MenuItemKind::Submenu(s) if s.text().unwrap() == name => Some(s.items().unwrap()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("no {name} menu"));
    found.iter().map(title).collect()
}

fn main() {
    let app = tauri::test::mock_builder().build(tauri::generate_context!()).unwrap();
    let menu = rf_code_tauri::app_menu(&app).unwrap();
    let top: Vec<String> = menu.items().unwrap().iter().map(title).collect();
    assert_eq!(top, ["submenu:RF Code", "submenu:Edit", "submenu:View"], "menu bar order");
    assert_eq!(rf_code_tauri::EDIT_MENU_TITLE, "Edit");
    // Predefined items only: AppKit routes their actions to the focused web view (no JS, no IPC).
    assert_eq!(
        submenu(&menu, "Edit"),
        [
            "predefined:Undo",
            "predefined:Redo",
            "predefined:",
            "predefined:Cut",
            "predefined:Copy",
            "predefined:Paste",
            "predefined:Select All",
        ],
        "standard Edit menu"
    );
    // The existing menus are unchanged.
    assert_eq!(submenu(&menu, "RF Code"), ["item:Stop", "item:Disconnect", "item:Quit RF Code"]);
    assert_eq!(submenu(&menu, "View"), ["item:Recover Display"]);
    // No libtest harness prints the result line here, so write it directly.
    use std::io::Write;
    writeln!(std::io::stdout(), "test edit_menu::bug_g51_2_standard_edit_menu ... ok").expect("stdout");
}
