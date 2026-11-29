//! The allowlist contains one entry per occurrence, including duplicates. Retire a site by
//! moving its line to retired.txt. The digest pins the union to the reviewed source tree;
//! adding an exception alongside new SQL cannot enlarge that budget.
use std::{fs, io, path::Path, sync::LazyLock};

use proc_macro2::{Delimiter, TokenStream, TokenTree};
use regex::Regex;
use sha2::{Digest, Sha256};

const ALLOWLIST: &str = include_str!("allowlist.txt");
const RETIRED: &str = include_str!("retired.txt");
const FROZEN_DIGEST: &str = "7669f019c6f00c83e9de34d04f2fc21af02e2f04f40c567f24e21c4683a78bdc";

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
        let statement = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        let digest = hex::encode(Sha256::digest(statement.as_bytes()));
        sites.push(format!("{file}\t{function}\t{kind}\t{digest}"));
    }
}

// Rust's lexer discards ordinary comments and preserves raw strings and macro arguments.
// Walk groups so literals inside format!/statement macros retain their enclosing function.
fn scan_tokens(stream: TokenStream, file: &str, function: &str, sites: &mut Vec<String>) {
    let mut tokens = stream.into_iter().peekable();
    let mut declaration = None;
    while let Some(token) = tokens.next() {
        match token {
            TokenTree::Punct(p) if p.as_char() == '#' => {
                if matches!(tokens.peek(), Some(TokenTree::Punct(bang)) if bang.as_char() == '!') {
                    tokens.next();
                }
                if matches!(tokens.peek(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Bracket) {
                    tokens.next();
                }
            }
            TokenTree::Ident(id) if id == "fn" => {
                if let Some(TokenTree::Ident(name)) = tokens.peek() {
                    declaration = Some(name.to_string());
                }
            }
            TokenTree::Punct(p) if p.as_char() == ';' => declaration = None,
            TokenTree::Group(group) => {
                let body = (group.delimiter() == Delimiter::Brace)
                    .then(|| declaration.take())
                    .flatten();
                scan_tokens(group.stream(), file, body.as_deref().unwrap_or(function), sites);
            }
            TokenTree::Literal(literal) => {
                if let Ok(string) = syn::parse_str::<syn::LitStr>(&literal.to_string()) {
                    literal_sites(&string.value(), file, function, sites);
                }
            }
            _ => {}
        }
    }
}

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
            let stream = source
                .parse()
                .map_err(|e| io::Error::other(format!("{relative}: {e}")))?;
            scan_tokens(stream, &relative, "", sites);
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

/// CI supplies the immutable PR base or previous branch tip. Keep exceptions retired across
/// subsequent changes, even when the old statement is restored at exactly the same location.
fn check_previous_allowlist(base: &str) -> io::Result<()> {
    use std::process::Command;
    const PATH: &str = "apps/api/src/locks/allowlist.txt";
    const LEGACY_ALLOWLIST: &str = "5aa261614223366d4f8483ba373179b00dc349d4db3f4258c686582a0c029e5f";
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
    if hex::encode(Sha256::digest(&old)) == LEGACY_ALLOWLIST {
        return Ok(());
    }
    let previous = std::str::from_utf8(&old).map_err(io::Error::other)?;
    let mut remaining = previous.lines();
    for current in ALLOWLIST.lines() {
        assert!(
            remaining.any(|site| site == current),
            "exception added since {base}: {current}"
        );
    }
    Ok(())
}

#[test]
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
    scan(&root, &root, &mut sites)?;
    sites.sort();
    assert_eq!(
        sites,
        ALLOWLIST.lines().collect::<Vec<_>>(),
        "move new locks into locks/ and retire migrated exceptions"
    );
    Ok(())
}
