//! Synthetic packages and accepting signers only. The production pre-spawn path never executes.
use super::*;
use crate::provider::codex_cli::{self, InstallKind};
use std::cell::Cell;
use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

struct Fixture {
    dir: PathBuf,
    root: PathBuf,
    link: PathBuf,
}
impl Fixture {
    fn new(install: InstallKind) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        // Resolve the OS temp alias before recording the same canonical C1 discovery paths.
        let dir = fs::canonicalize(std::env::temp_dir()).unwrap().join(format!(
            "forge-c2-adapt-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let root = dir.join("package");
        fs::create_dir_all(dir.join("prefix/bin")).unwrap();
        fs::create_dir_all(root.join("codex-resources")).unwrap();
        let target = if cfg!(target_arch = "aarch64") { "aarch64-apple-darwin" } else { "x86_64-apple-darwin" };
        let exec = if install == InstallKind::Native { r#", "execServer":"bin/codex-exec-server""# } else { "" };
        fs::write(root.join("codex-package.json"), format!(
            r#"{{"layoutVersion":1,"version":"0.177.1","target":"{target}","variant":"codex","entrypoint":"bin/codex","resourcesDir":"codex-resources","pathDir":"codex-path"{exec}}}"#
        )).unwrap();
        for path in ["bin/codex", "bin/codex-code-mode-host", "codex-path/rg"] {
            Self::code(&root.join(path));
        }
        if install == InstallKind::Native {
            Self::code(&root.join("bin/codex-exec-server"));
        }
        let link = dir.join("prefix/bin/codex");
        if install == InstallKind::Native {
            symlink(root.join("bin/codex"), &link).unwrap();
        } else {
            let wrapper = dir.join("prefix/lib/node_modules/@openai/codex/bin/codex.js");
            fs::create_dir_all(wrapper.parent().unwrap()).unwrap();
            fs::write(&wrapper, b"synthetic wrapper; never read or executed").unwrap();
            symlink(wrapper, &link).unwrap();
        }
        Self { dir, root, link }
    }
    fn code(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        let cpu: u32 = if cfg!(target_arch = "aarch64") { 0x0100_000c } else { 0x0100_0007 };
        let mut header = [0u8; 32];
        header[..4].copy_from_slice(&[0xcf, 0xfa, 0xed, 0xfe]);
        header[4..8].copy_from_slice(&cpu.to_le_bytes());
        header[8..12].copy_from_slice(&3u32.to_le_bytes());
        header[12..16].copy_from_slice(&2u32.to_le_bytes());
        fs::write(path, header).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fn package(&self, install: InstallKind) -> Package {
        check_package(&self.root, install, &self.link, &Accept).unwrap()
    }
    fn command(&self, package: &Package, signer: &dyn Signer) -> Result<Command, Error> {
        OwnedProcess::checked_command(
            &LaunchGate { generation: 7 },
            &LauncherEnvironment::synthetic(7, Vec::new()),
            package,
            signer,
            &self.dir,
        )
    }
    fn spawn(&self, package: &Package) -> Result<OwnedProcess, Error> {
        OwnedProcess::spawn(
            &LaunchGate { generation: 7 },
            &LauncherEnvironment::synthetic(7, Vec::new()),
            package,
            &Accept,
            &self.dir,
        )
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.dir).unwrap();
    }
}
struct Accept;
impl Signer for Accept {
    fn verify(&self, _: &Path, _: &str) -> Result<(), codex_cli::Error> {
        Ok(())
    }
}

#[test]
fn c2_adapt_preserves_native_and_npm_discovery_without_executing() {
    for install in [InstallKind::Native, InstallKind::NpmNative] {
        let fixture = Fixture::new(install);
        let package = fixture.package(install);
        let command = fixture.command(&package, &Accept).unwrap();
        assert_eq!(command.get_program(), package.entry);
        assert_eq!(command.get_args().collect::<Vec<_>>(), ARGV);
        assert_eq!(command.get_current_dir(), Some(fixture.dir.as_path()));
    }
}

#[test]
fn c2_adapt_rejects_prefix_entry_swap_even_with_the_same_final_binary() {
    for install in [InstallKind::Native, InstallKind::NpmNative] {
        let fixture = Fixture::new(install);
        let package = fixture.package(install);
        let original = fs::read_link(&fixture.link).unwrap();
        let intermediate = fixture.dir.join("prefix/bin/intermediate");
        symlink(original, &intermediate).unwrap();
        fs::remove_file(&fixture.link).unwrap();
        symlink(intermediate, &fixture.link).unwrap();
        assert!(matches!(fixture.command(&package, &Accept), Err(Error::Disabled)));
        assert!(matches!(fixture.spawn(&package), Err(Error::Disabled)));
    }
}

#[test]
fn c2_adapt_rejects_both_install_kind_changes() {
    for install in [InstallKind::Native, InstallKind::NpmNative] {
        let fixture = Fixture::new(install);
        let mut package = fixture.package(install);
        package.install = if install == InstallKind::Native { InstallKind::NpmNative } else { InstallKind::Native };
        assert!(matches!(fixture.command(&package, &Accept), Err(Error::VersionUnsupported)));
        assert!(matches!(fixture.spawn(&package), Err(Error::VersionUnsupported)));
    }
}

#[test]
fn c2_adapt_rejects_entry_swap_during_signer_revalidation() {
    struct Swap<'a> {
        fixture: &'a Fixture,
        calls: Cell<usize>,
        at: usize,
    }
    impl Signer for Swap<'_> {
        fn verify(&self, _: &Path, _: &str) -> Result<(), codex_cli::Error> {
            let call = self.calls.replace(self.calls.get() + 1);
            if call == self.at {
                let target = fs::read_link(&self.fixture.link).unwrap();
                let hop = self.fixture.dir.join("prefix/bin/late-hop");
                symlink(target, &hop).unwrap();
                fs::remove_file(&self.fixture.link).unwrap();
                symlink(hop, &self.fixture.link).unwrap();
            }
            Ok(())
        }
    }
    for at in [0, 4] {
        let fixture = Fixture::new(InstallKind::Native);
        let package = fixture.package(InstallKind::Native);
        assert!(matches!(
            fixture.command(&package, &Swap { fixture: &fixture, calls: Cell::new(0), at }),
            Err(Error::Disabled)
        ));
    }
}

#[test]
fn c2_adapt_rejects_public_launch_field_changes() {
    let fixture = Fixture::new(InstallKind::Native);
    let package = fixture.package(InstallKind::Native);
    let mut changed = package.clone();
    changed.entry = fixture.dir.join("not-the-checked-binary");
    assert!(matches!(fixture.command(&changed, &Accept), Err(Error::VersionUnsupported)));
    let mut changed = package;
    changed.version = codex_cli::Version(0, 177, 2);
    assert!(matches!(fixture.command(&changed, &Accept), Err(Error::VersionUnsupported)));
}

#[test]
fn c2_adapt_calls_revalidate_and_a_fresh_package_check() {
    struct Count(Cell<usize>);
    impl Signer for Count {
        fn verify(&self, _: &Path, _: &str) -> Result<(), codex_cli::Error> {
            self.0.set(self.0.get() + 1);
            Ok(())
        }
    }
    let fixture = Fixture::new(InstallKind::Native);
    let package = fixture.package(InstallKind::Native);
    let count = Count(Cell::new(0));
    fixture.command(&package, &count).unwrap();
    assert_eq!(count.0.get(), 8, "all four synthetic code files checked in each of the two C1 checks");
}

#[test]
fn c2_adapt_rejects_a_valid_c1_package_with_an_unpinned_version() {
    let fixture = Fixture::new(InstallKind::Native);
    let path = fixture.root.join("codex-package.json");
    let text = fs::read_to_string(&path).unwrap().replace("0.177.1", "0.177.2");
    fs::write(path, text).unwrap();
    let package = fixture.package(InstallKind::Native);
    assert!(matches!(fixture.command(&package, &Accept), Err(Error::VersionUnsupported)));
}
