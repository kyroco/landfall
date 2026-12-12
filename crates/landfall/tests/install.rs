// A person installs Landfall with the one command the readme gives, from a
// released download, on a machine with no Rust and no git (LAND-16).

mod released;

use std::path::Path;
use std::process::Command;

#[test]
fn the_install_command_installs_both_programs_from_a_release() {
    let place =
        Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("install-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&place);
    let download = released::release(&place.join("release"));
    let home = place.join("home");
    std::fs::create_dir_all(&home).unwrap();
    // The person's own login settings, which bash stops reading once a .bash_profile exists.
    std::fs::write(home.join(".profile"), "export LANDFALL_MARK=kept\n").unwrap();
    let path = released::bare_path(&place.join("tools"), &[]);

    let out = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
        &[("SHELL", "/bin/bash")],
    );
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{said}");
    let version = env!("CARGO_PKG_VERSION");
    assert!(said.starts_with(&format!("landfall {version}\n")), "{said}");
    // No folder this user may write is on their PATH, yet a new terminal, login or not, finds the programs by name and keeps the person's own settings (LAND-35 S1).
    for start in ["-l", "-i"] {
        let server = Command::new("/bin/bash")
            .args([
                start,
                "-c",
                "echo \"$LANDFALL_MARK\"; landfall-server --version",
            ])
            .env_clear()
            .env("HOME", &home)
            .env("PATH", &path)
            .output()
            .unwrap();
        let expected = if start == "-l" { "kept\n" } else { "\n" };
        assert_eq!(
            String::from_utf8_lossy(&server.stdout),
            format!("{expected}landfall-server {version}\n"),
            "bash {start}"
        );
    }

    // Run again over what it installed, as a person does to update, it still works.
    let again = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
        &[],
    );
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
}

#[test]
fn a_machine_that_cannot_run_the_programs_is_told_so_and_keeps_what_it_had() {
    use sha2::{Digest, Sha256};
    let place = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("install-refused-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&place);
    let release = place.join("release");
    let download = released::release(&release);
    // A server program this machine cannot run, listed in SHA256SUMS like any other.
    let file = if cfg!(target_os = "linux") {
        "landfall-server-linux-x86_64"
    } else {
        "landfall-server-mac-arm64"
    };
    let broken = b"\x7fELF not a program this machine can run".to_vec();
    std::fs::write(release.join(file), &broken).unwrap();
    let sum: String = Sha256::digest(&broken)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    let sums = std::fs::read_to_string(release.join("SHA256SUMS")).unwrap();
    let sums: String = sums
        .lines()
        .map(|line| {
            if line.ends_with(&format!(" {file}")) {
                format!("{sum}  {file}\n")
            } else {
                format!("{line}\n")
            }
        })
        .collect();
    std::fs::write(release.join("SHA256SUMS"), sums).unwrap();
    let home = place.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let path = released::bare_path(&place.join("tools"), &[]);

    let out = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
        &[],
    );
    let said = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{said}");
    assert!(
        said.starts_with(&format!(
            "This machine cannot run {file}, so nothing was installed; "
        )),
        "{said}"
    );
    let left: Vec<_> = std::fs::read_dir(home.join(".local/bin"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert!(left.is_empty(), "{left:?}");
}
