#![forbid(unsafe_code)]
fn main() {
    rf_code_tauri::run(tauri::generate_context!());
}
