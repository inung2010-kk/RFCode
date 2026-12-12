//! BUG-G51-2: the real native menu bar, built through Tauri (MockRuntime) on the main thread, must
//! carry the standard Edit menu. Without it WKWebView never receives selectAll:/copy:/paste:/undo:,
//! and ⌘A in the composer did nothing. `harness = false`: muda builds AppKit menus only on the main
//! thread, and the libtest harness runs tests on worker threads. The menu is installed through the
//! same `install_menu` that `run()` calls and read back from the app.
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

/// GUARD g51-2 L-1: `run()` must install exactly this menu. The setup closure calls `install_menu`,
/// and nothing else in the app sets a menu, so the check above covers the menu the app shows.
fn run_installs_this_menu() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let lib = std::fs::read_to_string(src.join("lib.rs")).expect("lib.rs");
    let setup = lib.split_once(".setup(|app| {").expect("run() has a setup closure").1;
    let setup = setup.split_once(".on_menu_event(").expect("setup ends before on_menu_event").0;
    assert_eq!(setup.matches("install_menu(app.handle())?;").count(), 1, "setup installs the menu once");
    let mut setters = 0;
    for entry in std::fs::read_dir(&src).expect("src") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|e| e == "rs") {
            let text = std::fs::read_to_string(&path).expect("source");
            setters += text.matches("set_menu(").count() + text.matches(".menu(").count();
        }
    }
    assert_eq!(setters, 1, "the only menu setter is install_menu");
}

fn main() {
    let app = tauri::test::mock_builder().build(tauri::generate_context!()).unwrap();
    rf_code_tauri::install_menu(app.handle()).unwrap();
    let menu = app.menu().expect("install_menu set the app menu");
    let top: Vec<String> = menu.items().unwrap().iter().map(title).collect();
    assert_eq!(top, ["submenu:RF Code", "submenu:Edit", "submenu:View"], "menu bar order");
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
    run_installs_this_menu();
    // No libtest harness prints the result line here, so write it directly.
    use std::io::Write;
    writeln!(std::io::stdout(), "test edit_menu::bug_g51_2_standard_edit_menu ... ok").expect("stdout");
}
