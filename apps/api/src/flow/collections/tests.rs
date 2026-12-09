fn normalized_non_comment_source(source: &str) -> String {
    source
        .lines()
        .filter(|line| !line.trim_start().starts_with("//"))
        .collect::<Vec<_>>()
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn rust_files_below(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut pending = vec![root.to_path_buf()];
    let mut files = Vec::new();
    while let Some(path) = pending.pop() {
        if path.is_dir() {
            for entry in std::fs::read_dir(path).expect("source directory reads") {
                pending.push(entry.expect("source directory entry reads").path());
            }
        } else if path.extension().is_some_and(|extension| extension == "rs") {
            files.push(path);
        }
    }
    files
}

fn sql_identifier_matches_table(identifier: &str, table: &str) -> bool {
    identifier == table
        || identifier
            .strip_suffix(table)
            .is_some_and(|prefix| prefix.ends_with('.'))
}

fn source_mutates_table(source: &str, table: &str) -> bool {
    let tokens = source
        .split(|character: char| !(character.is_ascii_alphanumeric() || matches!(character, '_' | '.')))
        .filter(|token| !token.is_empty())
        .collect::<Vec<_>>();
    tokens.windows(2).any(|pair| {
        matches!(pair, [verb, identifier]
            if matches!(*verb, "copy" | "update" | "truncate")
                && sql_identifier_matches_table(identifier, table))
    }) || tokens.windows(3).any(|triple| {
        matches!(triple, [verb, modifier, identifier]
            if matches!(
                (*verb, *modifier),
                ("insert" | "merge", "into")
                    | ("delete", "from")
                    | ("update", "only")
                    | ("truncate", "table" | "only")
            ) && sql_identifier_matches_table(identifier, table))
    }) || tokens.windows(4).any(|quad| {
        matches!(quad, [verb, preposition, modifier, identifier]
            if matches!(
                (*verb, *preposition, *modifier),
                ("delete", "from", "only") | ("truncate", "table", "only")
            ) && sql_identifier_matches_table(identifier, table))
    })
}

/// Whether the parent module declares the file as `#[cfg(test)] mod <stem>;`, which excludes the
/// whole file from a production build (the declaration, not the file name, decides).
fn declared_cfg_test_module(path: &std::path::Path) -> bool {
    let (Some(stem), Some(dir)) = (path.file_stem().and_then(|s| s.to_str()), path.parent()) else {
        return false;
    };
    let mut parents = Vec::new();
    if stem == "mod" || stem == "lib" || stem == "main" {
        return false;
    }
    parents.push(dir.join("mod.rs"));
    parents.push(dir.join("lib.rs"));
    parents.push(dir.join("main.rs"));
    if let (Some(name), Some(grand)) = (dir.file_name(), dir.parent()) {
        parents.push(grand.join(format!("{}.rs", name.to_string_lossy())));
    }
    let declaration = format!("mod {stem};");
    parents
        .iter()
        .filter_map(|parent| std::fs::read_to_string(parent).ok())
        .any(|text| {
            // `#[cfg(test)]` followed by further attributes (possibly over several lines) and the
            // declaration; any other item ends the run of attributes.
            let mut cfg_test = false;
            for line in text.lines().map(str::trim) {
                if line.starts_with("//") {
                    continue;
                }
                if line == "#[cfg(test)]" {
                    cfg_test = true;
                } else if line.ends_with(&declaration) {
                    if cfg_test {
                        return true;
                    }
                } else if line.ends_with(';') || line.ends_with('}') || line.ends_with('{') {
                    cfg_test = false;
                }
            }
            false
        })
}

#[test]
fn flow_collection_forms_tables_untouched_scans_executable_sql_paths() {
    let manifest = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = manifest.join("../..");
    let forbidden_forms = ["project_forms", "form_records", "form_views", "form_record_field_index"];
    let allowed_forms_writers = [
        // An approved draft writes a form schema: `form.design` is checked, and the schema
        // version and the `form.updated` event are written in the same transaction through the
        // helpers of `routes/form.rs`.
        "apps/api/src/drafts/apply.rs",
        "apps/api/src/forms/native_create.rs",
        "apps/api/src/forms/native_update.rs",
        "apps/api/src/forms/projections.rs",
        // Relation v2 (B1a, architect PASS a6d0ef6f): the single writer of field-owned links.
        "apps/api/src/forms/relation_v2/write.rs",
        "apps/api/src/routes/form.rs",
        "apps/api/src/routes/form/records.rs",
        "apps/api/src/forms/signature_objects/worker.rs",
        "apps/api/src/routes/project.rs",
    ];
    let mut production_files = Vec::new();
    for root in ["apps/api/src", "apps/worker/src", "apps/mcp-server/src", "crates"] {
        production_files.extend(rust_files_below(&workspace.join(root)));
    }
    assert!(
        !production_files.is_empty(),
        "production SQL source scan must be non-empty"
    );
    let mut forms_sources = Vec::new();
    for path in production_files {
        let relative = path
            .strip_prefix(&workspace)
            .expect("production source stays below workspace")
            .to_string_lossy()
            .replace('\\', "/");
        let source = std::fs::read_to_string(&path).expect("source file reads");
        // An inner cfg(test) on the module excludes the entire file from a production build.
        // A path suffix or an individual test item is insufficient.
        if source
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty() && !line.starts_with("//"))
            == Some("#![cfg(test)]")
            || declared_cfg_test_module(&path)
        {
            continue;
        }
        let source = normalized_non_comment_source(&source);
        let normalized_sql = source.replace('"', "");
        let forms_writer = allowed_forms_writers.contains(&relative.as_str());
        // Owner assignment, computed-field schema updates, GDPR erasure metadata redaction
        // (`gdpr.rs` redacts `source` provenance scoped to `(workspace_id, created_by)`), and
        // delegated OAuth one-tap record transitions (`oauth/actions.rs` bumps `updated_at` after
        // running the native `relation_v2` transition pipeline) write only native `form_records`
        // rows.
        let record_writer = matches!(
            relative.as_str(),
            "apps/api/src/forms/relation_v2/owner.rs"
                | "apps/api/src/forms/relation_v2/computed.rs"
                | "apps/api/src/enterprise/gdpr.rs"
                | "apps/api/src/oauth/actions.rs"
        );
        for table in forbidden_forms {
            if !(forms_writer || record_writer && table == "form_records") {
                assert!(
                    !source_mutates_table(&normalized_sql, table),
                    "production source outside the reviewed Forms owners mutates {table}: {relative}"
                );
            }
        }
        if forms_writer || record_writer {
            forms_sources.push(source);
        }
    }
    assert!(
        !forms_sources.is_empty(),
        "reviewed Forms source scan must be non-empty"
    );
    let forms_sources = forms_sources.join(" ");
    for table in [
        "flow_objects",
        "collab_documents",
        "flow_collection_projections",
        "flow_field_projections",
        "flow_view_projections",
        "flow_record_projections",
        "flow_record_value_projections",
    ] {
        assert!(
            !forms_sources.contains(&format!(" from {table}")) && !forms_sources.contains(&format!(" join {table}")),
            "Forms executable SQL must not read Flow canonical table {table}"
        );
    }
}
