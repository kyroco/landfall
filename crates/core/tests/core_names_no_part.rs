// Fails if the core ever names a part (LAND-1, scenario 3; docs/adr/ADR-0001).
// The core may depend on nothing but Rust's standard library, so the compiler
// refuses any line of the core that names a part or a part's library.

use std::fs;
use std::path::Path;

#[test]
fn the_core_depends_on_no_other_crate() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    let mut in_dependencies = false;
    let mut named = vec![];
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            let section = line.trim_matches(|c| c == '[' || c == ']');
            in_dependencies = section
                .split('.')
                .any(|part| part.ends_with("dependencies"));
            if in_dependencies && section.contains("dependencies.") {
                named.push(section.to_string());
            }
        } else if in_dependencies && !line.is_empty() && !line.starts_with('#') {
            named.push(line.to_string());
        }
    }
    assert!(
        named.is_empty(),
        "the core must depend on nothing but the standard library, so it can never name a part; \
         a part plugs in through a point in crates/core/src/points.rs instead. Found in {}: {:?}",
        manifest.display(),
        named
    );
}
