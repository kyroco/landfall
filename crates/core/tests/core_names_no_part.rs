// Fails if the core ever names a part (LAND-1, scenario 3; docs/adr/ADR-0001).
// The core may depend on nothing but Rust's standard library, so the compiler
// refuses any line of the core that names a part or a part's library.

use std::fs;
use std::path::Path;
use std::process::Command;

#[test]
fn the_core_depends_on_no_other_crate() {
    // Cargo is asked with every feature, every machine and every kind of dependency, so none is left out.
    let output = Command::new(env!("CARGO"))
        .args([
            "tree",
            "--package",
            "landfall-core",
            "--all-features",
            "--target",
            "all",
        ])
        .args([
            "--edges",
            "normal,build,dev",
            "--depth",
            "1",
            "--prefix",
            "none",
            "--offline",
            "--manifest-path",
        ])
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

#[test]
fn the_core_pulls_in_no_file_from_outside_its_folder() {
    // `#[path]` and `include!` bring in code with no dependency, so the core uses neither.
    let mut found = vec![];
    let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let text = fs::read_to_string(&path).unwrap();
                if text.contains("#[path") || text.contains("include!(") {
                    found.push(path.display().to_string());
                }
            }
        }
    }
    assert!(
        found.is_empty(),
        "the core must not pull in files with #[path] or include!: {found:?}"
    );
}
