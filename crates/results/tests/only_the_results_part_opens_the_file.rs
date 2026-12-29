// Only the results part opens the results file (LAND-4, scenario 6; R3 in CLAUDE.md).
// To open a SQLite file a crate needs a SQLite library, so no crate of the
// workspace may reach one except by asking the results part, or the news part
// or the open work part, which each keep their own file (ADR-0009, ADR-0015).

use pluck_rust::unlabeled;
use std::process::Command;

const RESULTS_PART: &str = "landfall-results";
const OWN_FILES: [&str; 2] = ["landfall-news", "landfall-work"];

#[unlabeled("runs cargo tree on the workspace (rule R3), and calls no function of Landfall")]
#[test]
fn no_other_part_reaches_sqlite_but_through_the_results_part() {
    // Every crate of the workspace and everything it reaches, with every feature and every kind of dependency, nothing folded away.
    let output = Command::new(env!("CARGO"))
        .args(["tree", "--workspace", "--all-features", "--no-dedupe"])
        .args(["--edges", "normal,build,dev", "--prefix", "depth"])
        .args(["--format", "{p}", "--offline", "--manifest-path"])
        .arg(concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cargo tree failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let tree = String::from_utf8(output.stdout).unwrap();

    // Each line's path from its workspace crate is the lines above it with a smaller depth.
    let mut path: Vec<String> = vec![];
    let mut sqlite_through_results = false;
    let mut others = vec![];
    for line in tree.lines() {
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        let (Ok(depth), Some(name)) = (
            line[..digits].parse::<usize>(),
            line[digits..].split_whitespace().next(),
        ) else {
            continue;
        };
        path.truncate(depth);
        if name.contains("sqlite") {
            if path.iter().any(|on_the_way| on_the_way == RESULTS_PART) {
                sqlite_through_results = true;
            } else if !path
                .iter()
                .any(|on_the_way| OWN_FILES.contains(&on_the_way.as_str()))
            {
                others.push(format!("{} -> {name}", path.join(" -> ")));
            }
        }
        path.push(name.to_string());
    }
    assert!(
        sqlite_through_results,
        "the results part no longer reaches SQLite, so this check sees nothing: {tree}"
    );
    assert!(
        others.is_empty(),
        "only the results part may open the results file; ask it with the ResultStore point \
         in crates/core/src/points.rs instead. These reach SQLite on their own: {others:?}"
    );
}
