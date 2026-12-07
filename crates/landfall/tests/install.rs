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
    let path = released::bare_path(&place.join("tools"), &[]);

    let out = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
    );
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "{said}");
    let version = env!("CARGO_PKG_VERSION");
    assert!(said.starts_with(&format!("landfall {version}\n")), "{said}");
    assert!(said.contains("is not on your PATH"), "{said}");
    let server = Command::new(home.join("bin").join("landfall-server"))
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&server.stdout),
        format!("landfall-server {version}\n")
    );

    // Run again over what it installed, as a person does to update, it still works.
    let again = released::paste(
        "curl -fsSL https://github.com/kyroco/landfall/releases/latest/download/install.sh | sh",
        &home,
        &path,
        &download,
    );
    assert!(
        again.status.success(),
        "{}",
        String::from_utf8_lossy(&again.stderr)
    );
}
