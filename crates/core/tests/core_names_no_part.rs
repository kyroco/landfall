// Fails if the core ever names a part (LAND-1, scenario 3; docs/adr/ADR-0001).
// The core may depend on nothing but Rust's standard library, so the compiler
// refuses any line of the core that names a part or a part's library.

use pluck_rust::unlabeled;
use std::fs;
use std::path::Path;
use std::process::Command;

#[unlabeled("runs cargo tree on the core (rule R1), and calls no function of Landfall")]
#[test]
fn the_core_depends_on_no_other_crate() {
    // Cargo is asked with every feature and every machine, for what is built into the core: its normal and build dependencies. What only its tests use is left out.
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
            "normal,build",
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

#[unlabeled(
    "reads the files the compiler says it built the core from (rule R1), and calls no function of Landfall"
)]
#[test]
fn the_core_is_built_only_from_its_own_files() {
    // The compiler's own list of the files it read, with links followed, so no way of pulling in a file hides it.
    let core = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = core.join("../..").canonicalize().unwrap();
    let own = core.join("src").canonicalize().unwrap();
    // Where Cargo keeps the build differs between versions, so every folder of the target is searched.
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .unwrap()
        .to_path_buf();
    let mut lists = 0;
    let mut outside = vec![];
    let mut folders = vec![target.clone()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
                continue;
            }
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if !(name.starts_with("landfall_core") && name.ends_with(".d")) {
                continue;
            }
            lists += 1;
            for line in fs::read_to_string(&path).unwrap().lines() {
                let Some(file) = line.strip_suffix(':').filter(|file| !file.contains(": ")) else {
                    continue;
                };
                let file = workspace.join(file.replace("\\ ", " "));
                // Clippy lists the manifests it reads its lint settings from; what a manifest pulls in is the test above's to find.
                if file.file_name().is_some_and(|name| name == "Cargo.toml") {
                    continue;
                }
                // A file listed by an older build and since deleted is no longer part of the core.
                if let Ok(real) = file.canonicalize()
                    && !real.starts_with(&own)
                {
                    outside.push(real.display().to_string());
                }
            }
        }
    }
    assert!(
        lists > 0,
        "found no list of the core's files in {}",
        target.display()
    );
    assert!(
        outside.is_empty(),
        "the core must be built only from crates/core/src, but it read: {outside:?}"
    );
}
