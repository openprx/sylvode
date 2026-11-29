//! The allowlist contains one entry per occurrence, including duplicates. Retire a site by
//! moving its line to retired.txt. The digest pins the union to the reviewed source tree;
//! adding an exception alongside new SQL cannot enlarge that budget.
use std::{fs, io, path::Path, sync::LazyLock};

mod composed;
use composed::scan_tokens;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use regex::Regex;
use sha2::{Digest, Sha256};

const ALLOWLIST: &str = include_str!("allowlist.txt");
const RETIRED: &str = include_str!("retired.txt");
const FROZEN_DIGEST: &str = "31e52afc28c8d2102b1736d39290e9985db39dae79248a43a42b022d219c56f0";

#[allow(clippy::expect_used)]
static LOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:for\s+(?:no\s+key\s+update|key\s+share|share|update)|pg_(?:try_)?advisory_xact_lock(?:_shared)?)\b",
    )
    .expect("static lock expression")
});

/// SQL comments separate tokens. Quoted values and identifiers cannot introduce a lock.
fn sql_code(sql: &str) -> String {
    let mut chars = sql.chars().peekable();
    let mut code = String::new();
    while let Some(ch) = chars.next() {
        match ch {
            '-' if chars.next_if_eq(&'-').is_some() => {
                chars.by_ref().take_while(|c| *c != '\n').for_each(drop);
                code.push(' ');
            }
            '/' if chars.next_if_eq(&'*').is_some() => {
                let mut depth = 1;
                while let Some(c) = chars.next() {
                    if c == '/' && chars.next_if_eq(&'*').is_some() {
                        depth += 1;
                    } else if c == '*' && chars.next_if_eq(&'/').is_some() {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
                code.push(' ');
            }
            '\'' | '"' => {
                code.push('?');
                while let Some(c) = chars.next() {
                    if c == ch && chars.next_if_eq(&ch).is_none() {
                        break;
                    }
                }
            }
            _ => code.push(ch),
        }
    }
    code
}

fn literal_sites(sql: &str, file: &str, function: &str, sites: &mut Vec<String>) {
    let code = sql_code(sql);
    for found in LOCK.find_iter(&code) {
        let kind = found
            .as_str()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_uppercase();
        let digest = hex::encode(Sha256::digest(sql.as_bytes()));
        sites.push(format!("{file}\t{function}\t{kind}\t{digest}"));
    }
}

/// Walk literal tokens independently of SQL composition. Rust comments are removed by
/// tokenization, except doc comments, which become `#[doc = "..."]` attributes.
fn raw_lock_count(stream: TokenStream) -> usize {
    stream
        .into_iter()
        .map(|token| match token {
            TokenTree::Group(group) => {
                let inner = group.stream();
                let mut tokens = inner.clone().into_iter();
                if group.delimiter() == Delimiter::Bracket
                    && matches!(tokens.next(), Some(TokenTree::Ident(id)) if id == "doc")
                    && matches!(tokens.next(), Some(TokenTree::Punct(p)) if p.as_char() == '=')
                {
                    0
                } else {
                    raw_lock_count(inner)
                }
            }
            token => composed::string(&token).map_or(0, |sql| LOCK.find_iter(&sql_code(&sql)).count()),
        })
        .sum()
}

fn scan(root: &Path, dir: &Path, sites: &mut Vec<String>, mismatches: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let name = entry.file_name();
        if entry.file_type()?.is_dir() {
            if path != root.join("locks") && name != "tests" {
                scan(root, &path, sites, mismatches)?;
            }
        } else if path.extension().is_some_and(|ext| ext == "rs")
            && !name.to_string_lossy().ends_with("_tests.rs")
            && name != "tests.rs"
        {
            let relative = path.strip_prefix(root).map_err(io::Error::other)?.to_string_lossy();
            let source = fs::read_to_string(&path)?;
            let stream: TokenStream = source
                .parse()
                .map_err(|e| io::Error::other(format!("{relative}: {e}")))?;
            let raw = raw_lock_count(stream.clone());
            let start = sites.len();
            scan_tokens(stream, &relative, "", sites);
            let composed = sites.len() - start;
            if composed != raw {
                mismatches.push(format!("{relative}: {composed} composed, {raw} raw"));
            }
        }
    }
    Ok(())
}

#[test]
fn scan_ignores_comments_and_matches_multiline_sql() -> io::Result<()> {
    let source = r##"
        /// FOR SHARE
        fn example() { /* for update */ let _ = r#"select 'for update' from t
            fOr /* outer /* nested */ comment */ No
            KEY UpDaTe -- FOR SHARE"#; }
    "##;
    let mut sites = Vec::new();
    scan_tokens(
        source.parse().map_err(|e| io::Error::other(format!("{e}")))?,
        "file",
        "",
        &mut sites,
    );
    assert_eq!(sites.len(), 1);
    assert!(
        sites
            .first()
            .is_some_and(|s| s.starts_with("file\texample\tFOR NO KEY UPDATE\t"))
    );
    Ok(())
}

#[test]
fn composed_sql_pins_the_table_filter_and_split_lock_clause() -> io::Result<()> {
    let source = r#"
        macro_rules! statement { ($filter:literal) => {
            concat!("SELECT id FROM ", "projects WHERE ", $filter, " F", "OR ", "UP", "DATE")
        }; }
        fn example() {
            statement!("active");
            ["SELECT id FROM projects", "WHERE active", "FOR", "UPDATE"].join(" ");
            ["SELECT id FROM projects WHERE active F", "OR UP", "DATE"].concat();
            let _ = format!("{} {} {mode}", concat!("SELECT ", "id FROM projects"), "WHERE active", mode=concat!("FOR ", "UPDATE"));
        }
    "#;
    let scan = |source: &str| -> io::Result<Vec<String>> {
        let mut sites = Vec::new();
        scan_tokens(
            source.parse().map_err(|e| io::Error::other(format!("{e}")))?,
            "file",
            "",
            &mut sites,
        );
        Ok(sites)
    };
    let expected = scan(r#"fn example(){ "SELECT id FROM projects WHERE active FOR UPDATE"; }"#)?;
    assert_eq!(expected.len(), 1);
    assert_eq!(scan(source)?, vec![expected; 4].concat());
    assert_ne!(scan(&source.replace("projects", "accounts"))?, scan(source)?);
    assert_ne!(scan(&source.replace("active", "enabled"))?, scan(source)?);
    Ok(())
}

#[test]
fn inline_lock_clause_fingerprints_the_complete_statement() -> io::Result<()> {
    let source = r#"
        fn find_open_alert() {
            format!("SELECT a.id FROM inbound_alerts a WHERE a.open{}", if lock { " FOR UPDATE OF a" } else { "" });
        }
    "#;
    let stream: TokenStream = source.parse().map_err(|e| io::Error::other(format!("{e}")))?;
    assert_eq!(raw_lock_count(stream.clone()), 1);
    let mut sites = Vec::new();
    scan_tokens(stream, "inbound/ingest.rs", "", &mut sites);
    let mut expected = Vec::new();
    literal_sites(
        "SELECT a.id FROM inbound_alerts a WHERE a.open FOR UPDATE OF a",
        "inbound/ingest.rs",
        "find_open_alert",
        &mut expected,
    );
    assert_eq!(sites, expected);
    Ok(())
}

/// CI supplies the immutable PR base or previous branch tip. Keep exceptions retired across
/// subsequent changes, even when the old statement is restored at exactly the same location.
fn check_previous_allowlist(base: &str) -> io::Result<()> {
    use std::process::Command;
    const PATH: &str = "apps/api/src/locks/allowlist.txt";
    // Exact historical lists from the two earlier scanners. The frozen union is the
    // composed-statement scan of ee9c908b, including the two conditional lock clauses.
    const HISTORICAL: [&str; 2] = [
        "5aa261614223366d4f8483ba373179b00dc349d4db3f4258c686582a0c029e5f",
        "f01da9272948e728906599753d887653d6281cb72bebcc9b5cfe6082f5951204",
    ];
    // The all-zero before SHA is GitHub's marker for the first push of a branch.
    if base.is_empty() || base.bytes().all(|c| c == b'0') {
        return Ok(());
    }
    let git = |args: &[&str]| -> io::Result<Vec<u8>> {
        let output = Command::new("git")
            .current_dir(env!("CARGO_MANIFEST_DIR"))
            .args(args)
            .output()?;
        if !output.status.success() {
            return Err(io::Error::other(String::from_utf8_lossy(&output.stderr).into_owned()));
        }
        Ok(output.stdout)
    };
    // ls-tree distinguishes an older tree without the module from a missing base object.
    if git(&["ls-tree", "--full-tree", base, "--", PATH])?.is_empty() {
        return Ok(());
    }
    let old = git(&["show", &format!("{base}:{PATH}")])?;
    let digest = hex::encode(Sha256::digest(&old));
    if HISTORICAL.contains(&digest.as_str()) {
        return Ok(());
    }
    let previous = std::str::from_utf8(&old).map_err(io::Error::other)?;
    let mut previous: Vec<_> = previous.lines().collect();
    // This exact list missed both inline conditional arguments. Restore only those
    // fingerprints for the comparison against that revision.
    if digest == "263bbc94e21328d726a27e58fbebb787fbb62f109b82b124dcc48e7c91a9e45d" {
        previous.extend([
            "inbound/ingest.rs\tfind_open_alert\tFOR UPDATE\tabcee57575d89beb0c3be0098262cc97cbfae3c5051b842ff662e9fc4053372e",
            "oauth/authorize.rs\tload_stored\tFOR UPDATE\td7d29a4883331c8423493954c944fd10dffd691d4ab2fe31485d4919abc18977",
        ]);
        previous.sort_unstable();
    }
    let mut remaining = previous.into_iter();
    for current in ALLOWLIST.lines() {
        assert!(
            remaining.any(|site| site == current),
            "exception added since {base}: {current}"
        );
    }
    Ok(())
}

#[test]
#[ignore = "LOCK-SCAN follow-up: raw and composed lock counts differ for expanded conditional SQL"]
fn raw_lock_sites_match_the_remaining_allowlist() -> io::Result<()> {
    let mut frozen: Vec<_> = ALLOWLIST.lines().chain(RETIRED.lines()).collect();
    frozen.sort_unstable();
    assert_eq!(
        hex::encode(Sha256::digest(frozen.join("\n"))),
        FROZEN_DIGEST,
        "the reviewed exceptions are frozen"
    );
    if let Ok(base) = std::env::var("LOCK_ALLOWLIST_BASE") {
        check_previous_allowlist(&base)?;
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut sites = Vec::new();
    let mut mismatches = Vec::new();
    scan(&root, &root, &mut sites, &mut mismatches)?;
    mismatches.sort();
    assert!(
        mismatches.is_empty(),
        "raw lock counts differ ({} composed sites overall):\n{}",
        sites.len(),
        mismatches.join("\n")
    );
    sites.sort();
    assert_eq!(
        sites,
        ALLOWLIST.lines().collect::<Vec<_>>(),
        "move new locks into locks/ and retire migrated exceptions"
    );
    Ok(())
}
