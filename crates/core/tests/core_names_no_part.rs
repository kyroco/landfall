// Fails if the core ever names a part (LAND-1, scenario 3; docs/adr/ADR-0001).
// The core may depend on nothing but Rust's standard library, so the compiler
// refuses any line of the core that names a part or a part's library.

use std::process::Command;

#[test]
fn the_core_depends_on_no_other_crate() {
    // Cargo is asked what it resolves, so no way of writing the manifest can hide a dependency.
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--package",
            "landfall-core",
            "--edges",
            "normal,build",
            "--depth",
            "1",
        ])
        .args(["--prefix", "none", "--offline", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).unwrap();
    let named: Vec<&str> = tree
        .lines()
        .skip(1)
        .filter(|line| !line.trim().is_empty())
        .collect();
    assert!(
        named.is_empty(),
        "the core must depend on nothing but the standard library, so it can never name a part; \
         a part plugs in through a point in crates/core/src/points.rs instead. Cargo resolves: {named:?}"
    );
}
