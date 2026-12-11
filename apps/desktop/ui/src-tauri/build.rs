include!("command_names.rs");
fn main() {
    tauri_build::try_build(
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(RF_COMMANDS)),
    )
    .expect("RF app manifest build");
}
