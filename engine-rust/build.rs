use std::env;

fn main() {
    println!("cargo:rerun-if-env-changed=PROFILE");
    println!("cargo:rerun-if-env-changed=CARGO_FEATURE_TEST_PROVIDER");
    let test_provider = env::var_os("CARGO_FEATURE_TEST_PROVIDER").is_some();
    let release = env::var("PROFILE").is_ok_and(|profile| profile == "release");
    if test_provider && release {
        panic!("test-provider is a debug-only feature and must never be built in a release profile");
    }
}
