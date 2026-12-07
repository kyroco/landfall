// Only the results part opens the results file (LAND-4, scenario 6; R3 in CLAUDE.md).
// Every Rust way to open a SQLite file goes through the libsqlite3-sys crate, so
// no other crate of Landfall may reach it except by asking the results part.

use std::process::Command;

const RESULTS_PART: &str = "landfall-results";

#[test]
fn no_other_part_reaches_sqlite_but_through_the_results_part() {
    // Cargo is asked from SQLite outward, with every feature and every kind of dependency.
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--workspace", "--invert", "libsqlite3-sys"])
        .arg("--all-features")
        .args(["--edges", "normal,build,dev", "--prefix", "depth"])
        .args(["--offline", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).unwrap();
    let crates: Vec<(usize, String)> = tree
        .lines()
        .filter_map(|line| {
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            let depth = line[..digits].parse().ok()?;
            let name = line[digits..].split_whitespace().next()?.to_string();
            Some((depth, name))
        })
        .collect();
    assert!(
        crates.iter().any(|(_, name)| name == RESULTS_PART),
        "the results part no longer reaches SQLite, so this check sees nothing: {tree}"
    );

    // Each line's path back to SQLite is the lines above it with a smaller depth.
    let mut path: Vec<&str> = vec![];
    let mut others = vec![];
    for (depth, name) in &crates {
        path.truncate(*depth);
        let through_results = path.contains(&RESULTS_PART);
        if name.starts_with("landfall-") && name != RESULTS_PART && !through_results {
            others.push(format!("{name} (through {})", path.join(" <- ")));
        }
        path.push(name);
    }
    assert!(
        others.is_empty(),
        "only the results part may open the results file; ask it with the ResultStore point \
         in crates/core/src/points.rs instead. These reach SQLite on their own: {others:?}"
    );
}
