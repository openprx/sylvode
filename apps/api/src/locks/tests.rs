//! Frozen exceptions are individual source sites. Migrating a site requires removing its
//! entry. The same lock text added elsewhere in a file is a separate occurrence.
use std::{fs, io, path::Path};

const ALLOWLIST: &str = include_str!("allowlist.txt");
const LOCKS: [&str; 5] = [
    "FOR UPDATE",
    "FOR SHARE",
    "FOR KEY SHARE",
    "FOR NO KEY UPDATE",
    "pg_advisory_xact_lock",
];

fn scan(root: &Path, dir: &Path, sites: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if entry.file_type()?.is_dir() {
            if path != root.join("locks") && name != "tests" {
                scan(root, &path, sites)?;
            }
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !name.to_string_lossy().ends_with("_tests.rs")
            && name != "tests.rs"
        {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?.to_string_lossy();
            let source = fs::read_to_string(&path)?;
            let mut function = "";
            for line in source.lines().map(str::trim) {
                if let Some((_, declaration)) = line.split_once("fn ")
                    && let Some((name, _)) = declaration.split_once(['(', '<'])
                {
                    function = name;
                }
                if LOCKS.iter().any(|lock| line.contains(lock)) {
                    sites.push(format!("{relative}\t{function}\t{line}"));
                }
            }
        }
    }
    Ok(())
}

#[test]
fn raw_lock_sites_match_the_remaining_allowlist() -> io::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sites = Vec::new();
    scan(&root, &root, &mut sites)?;
    sites.sort();
    let expected: Vec<_> = ALLOWLIST.lines().collect();
    // Compare multisets, retaining duplicates within a function.
    assert_eq!(
        sites, expected,
        "move new locks into locks/ and remove migrated exceptions"
    );
    Ok(())
}
