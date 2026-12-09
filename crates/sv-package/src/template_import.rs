//! MIT / permissive open-source template converter (`sv.package.v1` + `sv.form.schema.v2`).
//!
//! Converts third-party open template definitions into pack-ready Sylvode form-template package
//! directories (`sv-package.json`, `contents/forms/<form_key>.json`, `locales/<bcp47>.json`),
//! enforcing a strict commercial-compliance SPDX license gate before any conversion runs.
//!
//! Supported formats:
//! - `baserow-json`: Baserow template / database export JSON (`tables[]` or `applications[].tables[]`).
//! - `xlsform-json`: `XLSForm` / Survey123 Designer JSON (`survey[]`, `choices[]`, `settings`).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use semver::Version;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::container::MANIFEST_NAME;
use crate::error::{ErrorCode, PackageError, Result};
use crate::manifest::{
    Bind, Compat, Kind, MAX_MANIFEST_LOCALES, MAX_MANIFEST_REGIONS, Manifest, Publisher, SCHEMA_ID,
    is_canonical_region, is_valid_bcp47_tag,
};
use crate::sign;

/// Commercial-friendly open SPDX license identifiers permitted by the template importer.
pub const ALLOWED_SPDX_LICENSES: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "CC-BY-4.0",
    "CC0-1.0",
    "Unlicense",
];

const PLACEHOLDER_KEY_ID: &str = "ed25519:00000000000000000000000000000000";
const DEFAULT_SV_MIN: &str = "0.6.0";
const FORM_SCHEMA_VERSION: &str = "sv.form.schema.v2";

/// Supported input template formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateFormat {
    /// Baserow JSON template or workspace export (`tables[]` / `applications[].tables[]`).
    BaserowJson,
    /// `XLSForm` / Survey123 Designer JSON (`survey[]` + `choices[]`).
    XlsFormJson,
}

impl TemplateFormat {
    /// Parses a CLI format flag value.
    ///
    /// # Errors
    /// Returns `ManifestInvalid` when the format name is not supported.
    pub fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "baserow-json" => Ok(Self::BaserowJson),
            "xlsform-json" => Ok(Self::XlsFormJson),
            other => Err(bad(format!(
                "unsupported template format `{other}`; expected `baserow-json` or `xlsform-json`"
            ))),
        }
    }

    /// Canonical format identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BaserowJson => "baserow-json",
            Self::XlsFormJson => "xlsform-json",
        }
    }
}

/// Configuration for importing a template into a `sv.package.v1` package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportOptions {
    /// Input template format.
    pub format: TemplateFormat,
    /// Package identifier (`<publisher>/<name>`).
    pub package_key: String,
    /// Explicit SPDX license identifier; when `None`, falls back to the input JSON's `license`/`spdx` metadata.
    pub spdx: Option<String>,
    /// Package semver version (defaults to `"0.1.0"`).
    pub version: String,
    /// Target canonical region codes (defaults to `["global"]`).
    pub regions: Vec<String>,
    /// Additional BCP-47 locales to declare and scaffold (defaults to `["en"]` plus extracted locales).
    pub locales: Vec<String>,
}

impl ImportOptions {
    /// Builds options with default version (`"0.1.0"`), region (`["global"]`) and locale (`["en"]`).
    #[must_use]
    pub fn new(format: TemplateFormat, package_key: impl Into<String>, spdx: Option<String>) -> Self {
        Self {
            format,
            package_key: package_key.into(),
            spdx,
            version: "0.1.0".to_owned(),
            regions: vec!["global".to_owned()],
            locales: vec!["en".to_owned()],
        }
    }
}

/// Result of converting a template into pack-ready `sv.package.v1` files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedPackage {
    /// Valid `sv.package.v1` manifest JSON (ready for `sv_package::pack` or `sv-pack pack`).
    pub manifest: Value,
    /// Content and locale files (`contents/forms/<key>.json`, `locales/<bcp47>.json`).
    pub files: BTreeMap<String, Vec<u8>>,
    /// Form keys generated from the input template, in order.
    pub form_keys: Vec<String>,
    /// Declared BCP-47 locales, deduplicated.
    pub locales: Vec<String>,
    /// Declared canonical regions, deduplicated.
    pub regions: Vec<String>,
    /// Validated SPDX license identifier.
    pub license: String,
}

fn bad(msg: impl Into<String>) -> PackageError {
    PackageError::new(ErrorCode::ManifestInvalid, msg)
}

/// Enforces the commercial-compliance SPDX license allowlist.
///
/// Only permissive / commercial-friendly open licenses in [`ALLOWED_SPDX_LICENSES`] are accepted.
/// Copyleft (`GPL-*`, `AGPL-*`, `LGPL-*`), source-available (`SSPL-*`, `BUSL-*`), empty, and
/// unrecognized identifiers are refused.
///
/// # Errors
/// Returns `ManifestInvalid` with an explicit commercial-compliance refusal message.
pub fn validate_spdx_license(raw: &str) -> Result<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(bad(format!(
            "SPDX license is required; allowed commercial-friendly licenses: {}",
            ALLOWED_SPDX_LICENSES.join(", ")
        )));
    }
    if let Some(&allowed) = ALLOWED_SPDX_LICENSES.iter().find(|&&id| id == trimmed) {
        return Ok(allowed);
    }
    let upper = trimmed.to_ascii_uppercase();
    let is_restricted = upper.starts_with("GPL")
        || upper.starts_with("AGPL")
        || upper.starts_with("LGPL")
        || upper.starts_with("SSPL")
        || upper.starts_with("BUSL")
        || upper.contains("-GPL")
        || upper.contains("-AGPL")
        || upper.contains("-LGPL");
    if is_restricted {
        return Err(bad(format!(
            "license `{trimmed}` is refused by the commercial compliance gate (copyleft and source-available licenses are forbidden; allowed: {})",
            ALLOWED_SPDX_LICENSES.join(", ")
        )));
    }
    Err(bad(format!(
        "license `{trimmed}` is not on the commercial-compliance SPDX allowlist; allowed: {}",
        ALLOWED_SPDX_LICENSES.join(", ")
    )))
}

/// Converts raw template JSON bytes into a validated, pack-ready [`ImportedPackage`].
///
/// # Errors
/// Returns `ManifestInvalid` when the SPDX license gate fails, options are invalid, or the input
/// JSON cannot be parsed into at least one form.
pub fn import_template(input_json: &[u8], options: &ImportOptions) -> Result<ImportedPackage> {
    let root: Value =
        serde_json::from_slice(input_json).map_err(|e| bad(format!("invalid input template JSON: {e}")))?;
    let license = resolve_and_validate_license(&root, options.spdx.as_deref())?;
    let (publisher_id, _package_name) = parse_package_key(&options.package_key)?;
    Version::parse(options.version.trim())
        .map_err(|e| bad(format!("version `{}` is not valid semver: {e}", options.version)))?;
    let regions = normalize_regions(&options.regions)?;
    let requested_locales = normalize_locales(&options.locales)?;

    let converted = match options.format {
        TemplateFormat::BaserowJson => convert_baserow(&root, license)?,
        TemplateFormat::XlsFormJson => convert_xlsform(&root, license)?,
    };

    if converted.forms.is_empty() {
        return Err(bad("template produced no forms"));
    }

    // Collect all locales: always `en`, plus requested locales, plus any extracted from input.
    let mut all_locales: Vec<String> = Vec::new();
    let mut push_locale = |tag: &str| -> Result<()> {
        if !is_valid_bcp47_tag(tag) {
            return Err(bad(format!("locale `{tag}` is not a valid BCP-47 tag")));
        }
        if !all_locales.iter().any(|existing| existing == tag) {
            all_locales.push(tag.to_owned());
        }
        Ok(())
    };
    push_locale("en")?;
    for tag in &requested_locales {
        push_locale(tag)?;
    }
    for tag in &converted.extracted_locales {
        push_locale(tag)?;
    }
    if all_locales.len() > MAX_MANIFEST_LOCALES {
        return Err(bad(format!(
            "template declares more than {MAX_MANIFEST_LOCALES} locales"
        )));
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut binds: BTreeMap<String, Bind> = BTreeMap::new();
    let mut form_keys: Vec<String> = Vec::with_capacity(converted.forms.len());

    for form in &converted.forms {
        let rel_path = format!("contents/forms/{}.json", form.key);
        let bytes = serde_json::to_vec_pretty(&form.document)
            .map_err(|e| bad(format!("serialize form `{}`: {e}", form.key)))?;
        files.insert(rel_path.clone(), bytes);
        binds.insert(
            form.key.clone(),
            Bind {
                kind: "form".to_owned(),
                create_from: Some(rel_path),
                requires_fields: BTreeMap::new(),
            },
        );
        form_keys.push(form.key.clone());
    }

    // Build external locale bundle JSON files (`locales/<bcp47>.json`) with nested string maps.
    for tag in &all_locales {
        let bundle = build_locale_bundle(&converted, tag);
        let bytes =
            serde_json::to_vec_pretty(&bundle).map_err(|e| bad(format!("serialize locale bundle `{tag}`: {e}")))?;
        files.insert(format!("locales/{tag}.json"), bytes);
    }

    let file_digests: BTreeMap<String, String> = files
        .iter()
        .map(|(path, data)| (path.clone(), sign::sha256_digest(data)))
        .collect();

    let mut summary = BTreeMap::new();
    summary.insert("en".to_owned(), sanitize_summary(&converted.summary_en));
    for (tag, text) in &converted.summary_i18n {
        if tag != "en" && is_valid_bcp47_tag(tag) {
            let clean = sanitize_summary(text);
            if !clean.is_empty() {
                summary.insert(tag.clone(), clean);
            }
        }
    }

    let manifest_struct = Manifest {
        schema: SCHEMA_ID.to_owned(),
        kind: Kind::FormTemplate,
        id: options.package_key.trim().to_owned(),
        version: options.version.trim().to_owned(),
        publisher: Publisher {
            id: publisher_id.to_owned(),
            key_id: PLACEHOLDER_KEY_ID.to_owned(),
        },
        sv: Compat {
            min: DEFAULT_SV_MIN.to_owned(),
            layout: None,
            form_schema: Some(FORM_SCHEMA_VERSION.to_owned()),
        },
        wit: None,
        summary,
        license: license.to_owned(),
        binds,
        requests: Vec::new(),
        actions: Vec::new(),
        rules: Vec::new(),
        messages: BTreeMap::new(),
        layouts: Vec::new(),
        pages: Vec::new(),
        site_bindings: Vec::new(),
        depends: Vec::new(),
        project: None,
        regions: regions.clone(),
        locales: all_locales.clone(),
        egress: Vec::new(),
        config_schema: None,
        secrets: Vec::new(),
        jobs: Vec::new(),
        providers: Vec::new(),
        payment_provider: None,
        files: file_digests,
    };

    manifest_struct.validate()?;
    let manifest_value = serde_json::to_value(&manifest_struct).map_err(|e| bad(format!("serialize manifest: {e}")))?;

    Ok(ImportedPackage {
        manifest: manifest_value,
        files,
        form_keys,
        locales: all_locales,
        regions,
        license: license.to_owned(),
    })
}

/// Writes an [`ImportedPackage`] to `out_dir` as a pack-ready `sv.package.v1` directory
/// containing `sv-package.json`, `contents/forms/*.json`, and `locales/*.json`.
///
/// # Errors
/// Returns `ZipInvalid` on filesystem I/O failures or `PathInvalid` if an entry path is invalid.
pub fn write_package_dir(imported: &ImportedPackage, out_dir: &Path) -> Result<()> {
    fs::create_dir_all(out_dir)
        .map_err(|e| PackageError::new(ErrorCode::ZipInvalid, format!("create output dir: {e}")))?;
    let manifest_bytes =
        serde_json::to_vec_pretty(&imported.manifest).map_err(|e| bad(format!("serialize manifest: {e}")))?;
    fs::write(out_dir.join(MANIFEST_NAME), manifest_bytes)
        .map_err(|e| PackageError::new(ErrorCode::ZipInvalid, format!("write {MANIFEST_NAME}: {e}")))?;

    for (rel_path, bytes) in &imported.files {
        crate::container::validate_entry_path(rel_path)?;
        let target = out_dir.join(rel_path);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| PackageError::new(ErrorCode::ZipInvalid, format!("create dir for `{rel_path}`: {e}")))?;
        }
        fs::write(&target, bytes)
            .map_err(|e| PackageError::new(ErrorCode::ZipInvalid, format!("write `{rel_path}`: {e}")))?;
    }
    Ok(())
}

/// Reads a template JSON file from `input_path`, converts it, and writes the pack-ready package
/// directory to `out_dir`.
///
/// # Errors
/// Returns an error if reading the file, validating the SPDX license, converting, or writing fails.
pub fn import_template_to_dir(input_path: &Path, out_dir: &Path, options: &ImportOptions) -> Result<ImportedPackage> {
    let bytes = fs::read(input_path).map_err(|e| {
        PackageError::new(
            ErrorCode::FileMissing,
            format!("read input `{}`: {e}", input_path.display()),
        )
    })?;
    let imported = import_template(&bytes, options)?;
    write_package_dir(&imported, out_dir)?;
    Ok(imported)
}

// -----------------------------------------------------------------------------
// Validation & normalization helpers
// -----------------------------------------------------------------------------

const LICENSE_POINTERS: &[&str] = &[
    "/license",
    "/spdx",
    "/metadata/license",
    "/metadata/spdx",
    "/settings/license",
    "/settings/spdx",
];

fn resolve_and_validate_license(root: &Value, cli_spdx: Option<&str>) -> Result<&'static str> {
    let mut declared_meta: Option<(&str, &'static str)> = None;

    for &ptr in LICENSE_POINTERS {
        let Some(val) = root.pointer(ptr) else {
            continue;
        };
        match val {
            Value::Null => {}
            Value::String(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let valid = validate_spdx_license(trimmed)?;
                if let Some((prev_ptr, prev_license)) = declared_meta {
                    if prev_license != valid {
                        return Err(bad(format!(
                            "conflicting SPDX licenses in input metadata: `{prev_license}` at `{prev_ptr}` disagrees with `{valid}` at `{ptr}`"
                        )));
                    }
                } else {
                    declared_meta = Some((ptr, valid));
                }
            }
            _ => {
                return Err(bad(format!(
                    "SPDX license metadata at `{ptr}` must be a string (non-string values are refused)"
                )));
            }
        }
    }

    let meta_license = declared_meta.map(|(_, lic)| lic);
    match (cli_spdx.map(str::trim).filter(|s| !s.is_empty()), meta_license) {
        (Some(cli), Some(valid_meta)) => {
            let valid_cli = validate_spdx_license(cli)?;
            if valid_meta != valid_cli {
                return Err(bad(format!(
                    "SPDX license mismatch: --spdx `{valid_cli}` disagrees with input metadata `{valid_meta}`"
                )));
            }
            Ok(valid_cli)
        }
        (Some(cli), None) => validate_spdx_license(cli),
        (None, Some(valid_meta)) => Ok(valid_meta),
        (None, None) => validate_spdx_license(""),
    }
}

fn parse_package_key(raw: &str) -> Result<(&str, &str)> {
    let trimmed = raw.trim();
    let Some((publisher, name)) = trimmed.split_once('/') else {
        return Err(bad(format!("package_key `{trimmed}` must match `<publisher>/<name>`")));
    };
    let seg_ok = |s: &str, max: usize| {
        let b = s.as_bytes();
        !b.is_empty()
            && b.len() <= max
            && b.first().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
            && b.iter()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
    };
    if !seg_ok(publisher, 39) || !seg_ok(name, 64) {
        return Err(bad(format!(
            "package_key `{trimmed}` must use lowercase ASCII letters, digits and `-` (`<publisher>/<name>`)"
        )));
    }
    Ok((publisher, name))
}

fn normalize_regions(raw: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let source: Vec<String> = if raw.is_empty() {
        vec!["global".to_owned()]
    } else {
        raw.to_vec()
    };
    for region in source {
        let code = region.trim().to_ascii_lowercase();
        if code.is_empty() {
            continue;
        }
        if !is_canonical_region(&code) {
            return Err(bad(format!("region `{code}` is not a canonical region code")));
        }
        if !out.contains(&code) {
            out.push(code);
        }
    }
    if out.is_empty() {
        out.push("global".to_owned());
    }
    if out.len() > MAX_MANIFEST_REGIONS {
        return Err(bad(format!("regions lists more than {MAX_MANIFEST_REGIONS} entries")));
    }
    Ok(out)
}

fn normalize_locales(raw: &[String]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for tag in raw {
        let trimmed = tag.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !is_valid_bcp47_tag(trimmed) {
            return Err(bad(format!("locale `{trimmed}` is not a valid BCP-47 tag")));
        }
        if !out.iter().any(|existing| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    Ok(out)
}

fn sanitize_text(raw: &str) -> String {
    raw.nfc()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

fn sanitize_summary(raw: &str) -> String {
    let clean = sanitize_text(raw);
    let truncated: String = clean.chars().take(480).collect();
    if truncated.is_empty() {
        "Imported form template".to_owned()
    } else {
        truncated
    }
}

/// Normalizes an arbitrary name into a valid Sylvode `snake_case` identifier (`^[a-z][a-z0-9_]{0,63}$`).
fn normalize_identifier(raw: &str, fallback: &str, used: &mut BTreeSet<String>) -> Result<String> {
    let mut base = String::with_capacity(raw.len().min(56));
    let mut prev_underscore = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            let lower = ch.to_ascii_lowercase();
            // Insert word boundary before uppercase camelCase transition when previous char was lowercase.
            if ch.is_ascii_uppercase()
                && !base.is_empty()
                && !prev_underscore
                && base.bytes().last().is_some_and(|b| b.is_ascii_lowercase())
            {
                base.push('_');
            }
            base.push(lower);
            prev_underscore = false;
        } else if !base.is_empty() && !prev_underscore {
            base.push('_');
            prev_underscore = true;
        }
        if base.len() >= 56 {
            break;
        }
    }
    let trimmed = base.trim_matches('_');
    let mut candidate = if trimmed.is_empty() {
        fallback.to_owned()
    } else if trimmed.as_bytes().first().is_some_and(u8::is_ascii_lowercase) {
        trimmed.to_owned()
    } else {
        format!("{fallback}_{trimmed}")
    };
    if candidate.len() > 56 {
        candidate.truncate(56);
        while candidate.ends_with('_') {
            candidate.pop();
        }
    }
    if candidate.is_empty() || !candidate.as_bytes().first().is_some_and(u8::is_ascii_lowercase) {
        fallback.clone_into(&mut candidate);
    }

    if used.insert(candidate.clone()) {
        return Ok(candidate);
    }
    for n in 2_u32..=9999 {
        let suffix = format!("_{n}");
        let max_prefix = 64_usize.saturating_sub(suffix.len());
        let mut prefix = candidate.chars().take(max_prefix).collect::<String>();
        while prefix.ends_with('_') {
            prefix.pop();
        }
        let next = format!("{prefix}{suffix}");
        if used.insert(next.clone()) {
            return Ok(next);
        }
    }
    Err(bad(format!("exhausted unique identifier suffixes for `{candidate}`")))
}

/// Builds a valid deterministic `field_id` (length `8..=80`, `[a-z0-9_]`).
fn make_field_id(form_key: &str, field_key: &str) -> String {
    let raw = format!("fld_{form_key}_{field_key}");
    let mut id: String = raw
        .chars()
        .filter(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == '_')
        .take(80)
        .collect();
    while id.len() < 8 {
        id.push('_');
        id.push('x');
    }
    id
}

// -----------------------------------------------------------------------------
// Intermediate converted representation
// -----------------------------------------------------------------------------

struct ConvertedTemplate {
    summary_en: String,
    summary_i18n: BTreeMap<String, String>,
    extracted_locales: Vec<String>,
    forms: Vec<ConvertedForm>,
}

struct ConvertedForm {
    key: String,
    name_en: String,
    name_i18n: BTreeMap<String, String>,
    field_labels: BTreeMap<String, BTreeMap<String, String>>,
    option_labels: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    document: Value,
}

fn build_locale_bundle(converted: &ConvertedTemplate, locale: &str) -> Value {
    let mut forms_obj = Map::new();
    for form in &converted.forms {
        let mut form_map = Map::new();
        let name_val = form
            .name_i18n
            .get(locale)
            .cloned()
            .unwrap_or_else(|| form.name_en.clone());
        form_map.insert("name".to_owned(), Value::String(name_val));

        let mut fields_map = Map::new();
        for (field_key, labels) in &form.field_labels {
            if let Some(label) = labels.get(locale).or_else(|| labels.get("en")) {
                fields_map.insert(field_key.clone(), Value::String(label.clone()));
            }
        }
        form_map.insert("fields".to_owned(), Value::Object(fields_map));

        if !form.option_labels.is_empty() {
            let mut options_map = Map::new();
            for (field_key, opts) in &form.option_labels {
                let mut field_opts = Map::new();
                for (opt_key, labels) in opts {
                    if let Some(label) = labels.get(locale).or_else(|| labels.get("en")) {
                        field_opts.insert(opt_key.clone(), Value::String(label.clone()));
                    }
                }
                if !field_opts.is_empty() {
                    options_map.insert(field_key.clone(), Value::Object(field_opts));
                }
            }
            if !options_map.is_empty() {
                form_map.insert("options".to_owned(), Value::Object(options_map));
            }
        }
        forms_obj.insert(form.key.clone(), Value::Object(form_map));
    }

    let summary_text = converted
        .summary_i18n
        .get(locale)
        .cloned()
        .unwrap_or_else(|| converted.summary_en.clone());

    json!({
        "package": {
            "summary": summary_text
        },
        "forms": Value::Object(forms_obj)
    })
}

// -----------------------------------------------------------------------------
// Converter 1: Baserow JSON (`baserow-json`)
// -----------------------------------------------------------------------------

fn collect_baserow_tables(root: &Value) -> Result<(String, Vec<&Value>)> {
    if let Some(tables) = root.get("tables").and_then(Value::as_array) {
        let title = root
            .get("name")
            .or_else(|| root.get("title"))
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Baserow template".to_owned());
        return Ok((title, tables.iter().collect()));
    }

    // Standard Baserow workspace export: `{ "applications": [ { "type": "database", "tables": [...] } ] }`
    // or a bare array of applications.
    let apps_opt = root
        .get("applications")
        .and_then(Value::as_array)
        .or_else(|| root.as_array());

    if let Some(apps) = apps_opt {
        let mut tables = Vec::new();
        let mut title = root
            .get("name")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty());
        for app in apps {
            let is_db = app.get("type").and_then(Value::as_str).is_none_or(|t| t == "database");
            if !is_db {
                continue;
            }
            if title.is_none() {
                title = app
                    .get("name")
                    .and_then(Value::as_str)
                    .map(sanitize_text)
                    .filter(|s| !s.is_empty());
            }
            if let Some(app_tables) = app.get("tables").and_then(Value::as_array) {
                tables.extend(app_tables.iter());
            }
        }
        if !tables.is_empty() {
            return Ok((title.unwrap_or_else(|| "Baserow template".to_owned()), tables));
        }
    }

    Err(bad(
        "baserow-json input must contain a non-empty `tables` array or `applications[].tables`",
    ))
}

fn convert_baserow(root: &Value, license: &str) -> Result<ConvertedTemplate> {
    let (title, raw_tables) = collect_baserow_tables(root)?;
    if raw_tables.is_empty() {
        return Err(bad("baserow-json input contains no tables"));
    }

    // First pass: assign stable snake_case form keys and build table id/name lookup for `link_row`.
    let mut used_form_keys = BTreeSet::new();
    let mut table_keys: Vec<String> = Vec::with_capacity(raw_tables.len());
    let mut id_to_form_key: BTreeMap<String, String> = BTreeMap::new();
    let mut name_to_form_key: BTreeMap<String, String> = BTreeMap::new();

    for (idx, table) in raw_tables.iter().enumerate() {
        let name = table
            .get("name")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("Table {}", idx + 1));
        let key = normalize_identifier(&name, "table", &mut used_form_keys)?;
        if let Some(id_val) = table.get("id") {
            let id_str = match id_val {
                Value::String(s) => s.clone(),
                Value::Number(n) => n.to_string(),
                _ => String::new(),
            };
            if !id_str.is_empty() {
                id_to_form_key.insert(id_str, key.clone());
            }
        }
        name_to_form_key.insert(name.to_ascii_lowercase(), key.clone());
        table_keys.push(key);
    }

    let mut forms = Vec::with_capacity(raw_tables.len());

    for (table, form_key) in raw_tables.iter().zip(table_keys.iter()) {
        let table_name = table
            .get("name")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| form_key.clone());
        let raw_fields = table
            .get("fields")
            .and_then(Value::as_array)
            .ok_or_else(|| bad(format!("baserow table `{table_name}` is missing a `fields` array")))?;

        let mut used_field_keys = BTreeSet::new();
        let mut sv_fields: Vec<Value> = Vec::with_capacity(raw_fields.len());
        let mut field_order: Vec<String> = Vec::with_capacity(raw_fields.len());
        let mut field_labels: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
        let mut option_labels: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>> = BTreeMap::new();
        let mut title_field: Option<String> = None;

        for (idx, raw_field) in raw_fields.iter().enumerate() {
            let label = raw_field
                .get("name")
                .and_then(Value::as_str)
                .map(sanitize_text)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format!("Field {}", idx + 1));
            let key = normalize_identifier(&label, "field", &mut used_field_keys)?;
            let field_id = make_field_id(form_key, &key);
            let baserow_type = raw_field
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("text")
                .trim()
                .to_ascii_lowercase();
            let required = raw_field
                .get("required")
                .and_then(Value::as_bool)
                .or_else(|| raw_field.get("primary").and_then(Value::as_bool))
                .unwrap_or(false);

            let mut field_obj = Map::new();
            field_obj.insert("field_id".to_owned(), Value::String(field_id));
            field_obj.insert("key".to_owned(), Value::String(key.clone()));
            field_obj.insert("label".to_owned(), Value::String(label.clone()));
            field_obj.insert("required".to_owned(), Value::Bool(required));
            field_obj.insert(
                "i18n_key".to_owned(),
                Value::String(format!("forms.{form_key}.fields.{key}")),
            );

            let sv_type = map_baserow_field(
                &baserow_type,
                raw_field,
                &mut field_obj,
                &id_to_form_key,
                &name_to_form_key,
                &mut option_labels,
                &key,
            )?;
            field_obj.insert("type".to_owned(), Value::String(sv_type.to_owned()));

            if title_field.is_none() && (required || matches!(sv_type, "text" | "email")) {
                title_field = Some(key.clone());
            }

            let mut labels_map = BTreeMap::new();
            labels_map.insert("en".to_owned(), label);
            field_labels.insert(key.clone(), labels_map);
            field_order.push(key);
            sv_fields.push(Value::Object(field_obj));
        }

        let title_template = title_field
            .or_else(|| field_order.first().cloned())
            .map_or_else(|| "{id}".to_owned(), |k| format!("{{{k}}}"));

        let document = json!({
            "key": form_key,
            "name": table_name,
            "description": format!("Imported from Baserow template `{title}` ({license})"),
            "title_template": title_template,
            "provenance": {
                "source_format": TemplateFormat::BaserowJson.as_str(),
                "spdx_license": license
            },
            "schema": {
                "version": FORM_SCHEMA_VERSION,
                "fields": sv_fields
            },
            "detail_layout": {
                "sections": [
                    {
                        "key": "main",
                        "title": table_name,
                        "fields": field_order
                    }
                ]
            }
        });

        let mut name_i18n = BTreeMap::new();
        name_i18n.insert("en".to_owned(), table_name.clone());

        forms.push(ConvertedForm {
            key: form_key.clone(),
            name_en: table_name,
            name_i18n,
            field_labels,
            option_labels,
            document,
        });
    }

    let description = root
        .get("description")
        .and_then(Value::as_str)
        .map(sanitize_text)
        .filter(|s| !s.is_empty());
    let summary_en = description.unwrap_or_else(|| format!("{title} (imported from Baserow, SPDX: {license})"));

    Ok(ConvertedTemplate {
        summary_en,
        summary_i18n: BTreeMap::new(),
        extracted_locales: vec!["en".to_owned()],
        forms,
    })
}

fn map_baserow_field(
    baserow_type: &str,
    raw_field: &Value,
    field_obj: &mut Map<String, Value>,
    id_to_form_key: &BTreeMap<String, String>,
    name_to_form_key: &BTreeMap<String, String>,
    option_labels: &mut BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    field_key: &str,
) -> Result<&'static str> {
    let sv_type = match baserow_type {
        "long_text" => "textarea",
        "number" => {
            let decimals = raw_field
                .get("number_decimal_places")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            if decimals == 0 { "integer" } else { "number" }
        }
        "rating" => "rating",
        "boolean" => "boolean",
        "date" => {
            let include_time = raw_field
                .get("date_include_time")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            if include_time { "datetime" } else { "date" }
        }
        "single_select" | "multiple_select" => {
            let mut opts: Vec<String> = Vec::new();
            let mut opt_i18n: BTreeMap<String, BTreeMap<String, String>> = BTreeMap::new();
            let mut used_opts = BTreeSet::new();
            if let Some(items) = raw_field.get("select_options").and_then(Value::as_array) {
                for item in items {
                    let raw_val = item
                        .get("value")
                        .or_else(|| item.get("name"))
                        .and_then(Value::as_str)
                        .or_else(|| item.as_str())
                        .map(sanitize_text)
                        .unwrap_or_default();
                    if raw_val.is_empty() {
                        continue;
                    }
                    let opt_key = normalize_identifier(&raw_val, "opt", &mut used_opts)?;
                    opts.push(opt_key.clone());
                    let mut m = BTreeMap::new();
                    m.insert("en".to_owned(), raw_val);
                    opt_i18n.insert(opt_key, m);
                }
            }
            if opts.is_empty() {
                opts.push("default".to_owned());
            }
            field_obj.insert(
                "options".to_owned(),
                Value::Array(opts.into_iter().map(Value::String).collect()),
            );
            if !opt_i18n.is_empty() {
                option_labels.insert(field_key.to_owned(), opt_i18n);
            }
            if baserow_type == "single_select" {
                "single_select"
            } else {
                "multi_select"
            }
        }
        "email" => "email",
        "url" => {
            field_obj.insert(
                "rules".to_owned(),
                json!({
                    "validate": [{ "rule": "url" }]
                }),
            );
            "text"
        }
        "phone_number" => "phone",
        "file" => "attachment",
        "link_row" => {
            let target_key = match raw_field.get("link_row_table_id").and_then(|v| match v {
                Value::String(s) => id_to_form_key.get(s).cloned(),
                Value::Number(n) => id_to_form_key.get(&n.to_string()).cloned(),
                _ => None,
            }) {
                Some(key) => Some(key),
                None => match raw_field
                    .get("link_row_table")
                    .or_else(|| raw_field.get("target_table"))
                    .and_then(Value::as_str)
                {
                    Some(name) => {
                        if let Some(existing) = name_to_form_key.get(&name.trim().to_ascii_lowercase()) {
                            Some(existing.clone())
                        } else {
                            let mut tmp = BTreeSet::new();
                            Some(normalize_identifier(name, "table", &mut tmp)?)
                        }
                    }
                    None => None,
                },
            };
            let mut relation = Map::new();
            if let Some(target) = target_key {
                relation.insert("target_form_key".to_owned(), Value::String(target));
            }
            let multiple = raw_field
                .get("link_row_multiple_relationships")
                .and_then(Value::as_bool)
                .unwrap_or(true);
            relation.insert("multiple".to_owned(), Value::Bool(multiple));
            field_obj.insert("relation".to_owned(), Value::Object(relation));
            "relation"
        }
        "formula" => {
            if let Some(expr) = raw_field.get("formula").and_then(Value::as_str) {
                field_obj.insert("formula".to_owned(), Value::String(sanitize_text(expr)));
            }
            "formula"
        }
        "created_on" | "last_modified" => {
            field_obj.insert("read_only".to_owned(), Value::Bool(true));
            field_obj.insert("system_timestamp".to_owned(), Value::String(baserow_type.to_owned()));
            "datetime"
        }
        "autonumber" => "autonumber",
        "lookup" => "lookup",
        _ => "text",
    };
    Ok(sv_type)
}

// -----------------------------------------------------------------------------
// Converter 2: XLSForm / Survey123 JSON (`xlsform-json`)
// -----------------------------------------------------------------------------

fn language_name_to_bcp47(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Handle patterns like `Chinese (zh)` or `English (en)` or `Spanish (es-419)`.
    if let (Some(open), Some(close)) = (trimmed.rfind('('), trimmed.rfind(')'))
        && close > open + 1
        && let Some(inner) = trimmed.get(open + 1..close).map(str::trim)
        && is_valid_bcp47_tag(inner)
    {
        return Some(inner.to_owned());
    }
    if is_valid_bcp47_tag(trimmed) {
        return Some(trimmed.to_owned());
    }
    let normalized = trimmed.replace('_', "-");
    if is_valid_bcp47_tag(&normalized) {
        return Some(normalized);
    }
    match trimmed.to_ascii_lowercase().as_str() {
        "english" | "en-us" => Some("en".to_owned()),
        "chinese" | "simplified chinese" | "中文" | "简体中文" => Some("zh".to_owned()),
        "traditional chinese" | "繁體中文" => Some("zh-TW".to_owned()),
        "spanish" | "español" => Some("es".to_owned()),
        "french" | "français" => Some("fr".to_owned()),
        "german" | "deutsch" => Some("de".to_owned()),
        "japanese" | "日本語" => Some("ja".to_owned()),
        "korean" | "한국어" => Some("ko".to_owned()),
        "arabic" | "العربية" => Some("ar".to_owned()),
        "portuguese" | "português" => Some("pt".to_owned()),
        "russian" | "русский" => Some("ru".to_owned()),
        "hindi" => Some("hi".to_owned()),
        "indonesian" => Some("id".to_owned()),
        "vietnamese" => Some("vi".to_owned()),
        "thai" => Some("th".to_owned()),
        _ => None,
    }
}

fn extract_xlsform_labels(obj: &Map<String, Value>, fallback: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if let Some(label_val) = obj.get("label") {
        match label_val {
            Value::String(s) => {
                let clean = sanitize_text(s);
                if !clean.is_empty() {
                    out.insert("en".to_owned(), clean);
                }
            }
            Value::Object(map) => {
                for (lang_key, val) in map {
                    if let Some(text) = val.as_str().map(sanitize_text).filter(|s| !s.is_empty())
                        && let Some(tag) = language_name_to_bcp47(lang_key)
                    {
                        out.insert(tag, text);
                    }
                }
            }
            _ => {}
        }
    }
    // Also inspect colon-qualified XLSForm columns: `label::English`, `label::Chinese`, `label::zh`, etc.
    for (k, v) in obj {
        if let Some(lang_part) = k.strip_prefix("label::")
            && let Some(text) = v.as_str().map(sanitize_text).filter(|s| !s.is_empty())
            && let Some(tag) = language_name_to_bcp47(lang_part)
        {
            out.insert(tag, text);
        }
    }
    if !out.contains_key("en") {
        let fallback_label = out.values().next().cloned().unwrap_or_else(|| sanitize_text(fallback));
        out.insert("en".to_owned(), fallback_label);
    }
    out
}

fn xlsform_required(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => matches!(s.trim().to_ascii_lowercase().as_str(), "yes" | "true" | "1"),
        Some(Value::Number(n)) => n.as_i64() == Some(1),
        _ => false,
    }
}

struct XlsChoice {
    key: String,
    labels: BTreeMap<String, String>,
}

fn parse_xlsform_choices(
    root: &Value,
    extracted_locales: &mut BTreeSet<String>,
) -> Result<BTreeMap<String, Vec<XlsChoice>>> {
    let mut lists: BTreeMap<String, Vec<XlsChoice>> = BTreeMap::new();
    let Some(rows) = root.get("choices").and_then(Value::as_array) else {
        return Ok(lists);
    };
    let mut used_per_list: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in rows {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let list_name = obj
            .get("list_name")
            .or_else(|| obj.get("list name"))
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if list_name.is_empty() {
            continue;
        }
        let raw_name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if raw_name.is_empty() {
            continue;
        }
        let used = used_per_list.entry(list_name.to_owned()).or_default();
        let key = normalize_identifier(raw_name, "opt", used)?;
        let labels = extract_xlsform_labels(obj, raw_name);
        for lang in labels.keys() {
            extracted_locales.insert(lang.clone());
        }
        lists
            .entry(list_name.to_owned())
            .or_default()
            .push(XlsChoice { key, labels });
    }
    Ok(lists)
}

struct XlsFormBuilder {
    form_key: String,
    form_name_en: String,
    form_name_i18n: BTreeMap<String, String>,
    used_field_keys: BTreeSet<String>,
    fields: Vec<Value>,
    field_labels: BTreeMap<String, BTreeMap<String, String>>,
    option_labels: BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    sections: Vec<(String, String, Vec<String>)>,
    current_section: usize,
    title_field: Option<String>,
}

impl XlsFormBuilder {
    fn new(form_key: String, form_name_en: String, form_name_i18n: BTreeMap<String, String>) -> Self {
        let initial_section = ("main".to_owned(), form_name_en.clone(), Vec::new());
        Self {
            form_key,
            form_name_en,
            form_name_i18n,
            used_field_keys: BTreeSet::new(),
            fields: Vec::new(),
            field_labels: BTreeMap::new(),
            option_labels: BTreeMap::new(),
            sections: vec![initial_section],
            current_section: 0,
            title_field: None,
        }
    }

    fn push_field(&mut self, key: String, field: Value, labels: BTreeMap<String, String>, is_title_candidate: bool) {
        if self.title_field.is_none() && is_title_candidate {
            self.title_field = Some(key.clone());
        }
        if let Some((_, _, fields)) = self.sections.get_mut(self.current_section) {
            fields.push(key.clone());
        }
        self.field_labels.insert(key, labels);
        self.fields.push(field);
    }

    fn finish(self, source_title: &str, license: &str) -> ConvertedForm {
        let all_keys: Vec<String> = self
            .fields
            .iter()
            .filter_map(|f| f.get("key").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let title_template = self
            .title_field
            .or_else(|| all_keys.first().cloned())
            .map_or_else(|| "{id}".to_owned(), |k| format!("{{{k}}}"));

        let sections_json: Vec<Value> = self
            .sections
            .into_iter()
            .filter(|(_, _, flds)| !flds.is_empty())
            .map(|(sec_key, sec_title, flds)| {
                json!({
                    "key": sec_key,
                    "title": sec_title,
                    "fields": flds
                })
            })
            .collect();

        let document = json!({
            "key": self.form_key,
            "name": self.form_name_en,
            "description": format!("Imported from XLSForm `{source_title}` ({license})"),
            "title_template": title_template,
            "provenance": {
                "source_format": TemplateFormat::XlsFormJson.as_str(),
                "spdx_license": license
            },
            "schema": {
                "version": FORM_SCHEMA_VERSION,
                "fields": self.fields
            },
            "detail_layout": {
                "sections": sections_json
            }
        });

        ConvertedForm {
            key: self.form_key,
            name_en: self.form_name_en,
            name_i18n: self.form_name_i18n,
            field_labels: self.field_labels,
            option_labels: self.option_labels,
            document,
        }
    }
}

fn convert_xlsform(root: &Value, license: &str) -> Result<ConvertedTemplate> {
    let survey = root
        .get("survey")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("xlsform-json input must contain a `survey` array"))?;
    if survey.is_empty() {
        return Err(bad("xlsform-json `survey` array is empty"));
    }

    let mut extracted_locales = BTreeSet::new();
    extracted_locales.insert("en".to_owned());
    let choices = parse_xlsform_choices(root, &mut extracted_locales)?;

    let settings = root.get("settings").and_then(Value::as_object);
    let raw_title = root
        .get("title")
        .or_else(|| root.get("name"))
        .or_else(|| settings.and_then(|s| s.get("form_title")))
        .and_then(Value::as_str)
        .map(sanitize_text)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "XLSForm Survey".to_owned());

    let raw_form_id = settings
        .and_then(|s| s.get("form_id"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&raw_title);

    let mut used_form_keys = BTreeSet::new();
    let main_form_key = normalize_identifier(raw_form_id, "survey", &mut used_form_keys)?;
    let mut main_name_i18n = BTreeMap::new();
    main_name_i18n.insert("en".to_owned(), raw_title.clone());
    if let Some(title_map) = root.get("title_i18n").and_then(Value::as_object) {
        for (k, v) in title_map {
            if let Some(text) = v.as_str().map(sanitize_text).filter(|s| !s.is_empty())
                && let Some(tag) = language_name_to_bcp47(k)
            {
                extracted_locales.insert(tag.clone());
                main_name_i18n.insert(tag, text);
            }
        }
    }

    let mut builder_stack: Vec<XlsFormBuilder> = vec![XlsFormBuilder::new(
        main_form_key,
        raw_title.clone(),
        main_name_i18n.clone(),
    )];
    let mut repeat_forms: Vec<ConvertedForm> = Vec::new();
    let mut section_keys_used: BTreeSet<String> = BTreeSet::from(["main".to_owned()]);

    for (idx, row) in survey.iter().enumerate() {
        let Some(obj) = row.as_object() else {
            continue;
        };
        let raw_type = obj
            .get("type")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default();
        if raw_type.is_empty() {
            continue;
        }
        let type_lower = raw_type.to_ascii_lowercase();
        let raw_name = obj
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map_or_else(|| format!("q_{}", idx + 1), str::to_owned);

        if type_lower == "begin_group" || type_lower == "begin group" {
            let labels = extract_xlsform_labels(obj, &raw_name);
            for lang in labels.keys() {
                extracted_locales.insert(lang.clone());
            }
            let sec_key = normalize_identifier(&raw_name, "section", &mut section_keys_used)?;
            let sec_title = labels.get("en").cloned().unwrap_or_else(|| raw_name.clone());
            if let Some(active) = builder_stack.last_mut() {
                active.sections.push((sec_key, sec_title, Vec::new()));
                active.current_section = active.sections.len().saturating_sub(1);
            }
            continue;
        }
        if type_lower == "end_group" || type_lower == "end group" {
            if let Some(active) = builder_stack.last_mut() {
                active.current_section = 0;
            }
            continue;
        }
        if type_lower == "begin_repeat" || type_lower == "begin repeat" {
            let labels = extract_xlsform_labels(obj, &raw_name);
            for lang in labels.keys() {
                extracted_locales.insert(lang.clone());
            }
            let repeat_form_key = normalize_identifier(&raw_name, "repeat", &mut used_form_keys)?;
            let repeat_title = labels.get("en").cloned().unwrap_or_else(|| raw_name.clone());
            if let Some(parent) = builder_stack.last_mut() {
                let child_field_key = normalize_identifier(&raw_name, "items", &mut parent.used_field_keys)?;
                let field_id = make_field_id(&parent.form_key, &child_field_key);
                let mut field_obj = Map::new();
                field_obj.insert("field_id".to_owned(), Value::String(field_id));
                field_obj.insert("key".to_owned(), Value::String(child_field_key.clone()));
                field_obj.insert("label".to_owned(), Value::String(repeat_title.clone()));
                field_obj.insert("type".to_owned(), Value::String("child_table".to_owned()));
                field_obj.insert(
                    "required".to_owned(),
                    Value::Bool(xlsform_required(obj.get("required"))),
                );
                field_obj.insert("child_form_key".to_owned(), Value::String(repeat_form_key.clone()));
                field_obj.insert(
                    "i18n_key".to_owned(),
                    Value::String(format!("forms.{}.fields.{child_field_key}", parent.form_key)),
                );
                if let Some(relevant) = obj
                    .get("relevant")
                    .and_then(Value::as_str)
                    .map(sanitize_text)
                    .filter(|s| !s.is_empty())
                {
                    field_obj.insert(
                        "visibility".to_owned(),
                        json!({ "expression": relevant, "dialect": "xlsform" }),
                    );
                }
                parent.push_field(child_field_key, Value::Object(field_obj), labels.clone(), false);
            }
            builder_stack.push(XlsFormBuilder::new(repeat_form_key, repeat_title, labels));
            continue;
        }
        if type_lower == "end_repeat" || type_lower == "end repeat" {
            if builder_stack.len() > 1
                && let Some(finished) = builder_stack.pop()
            {
                repeat_forms.push(finished.finish(&raw_title, license));
            }
            continue;
        }

        let labels = extract_xlsform_labels(obj, &raw_name);
        for lang in labels.keys() {
            extracted_locales.insert(lang.clone());
        }
        let label_en = labels.get("en").cloned().unwrap_or_else(|| raw_name.clone());
        let required = xlsform_required(obj.get("required"));

        let Some(active) = builder_stack.last_mut() else {
            continue;
        };
        let field_key = normalize_identifier(&raw_name, "field", &mut active.used_field_keys)?;
        let field_id = make_field_id(&active.form_key, &field_key);

        let mut field_obj = Map::new();
        field_obj.insert("field_id".to_owned(), Value::String(field_id));
        field_obj.insert("key".to_owned(), Value::String(field_key.clone()));
        field_obj.insert("label".to_owned(), Value::String(label_en));
        field_obj.insert("required".to_owned(), Value::Bool(required));
        field_obj.insert(
            "i18n_key".to_owned(),
            Value::String(format!("forms.{}.fields.{field_key}", active.form_key)),
        );

        if let Some(relevant) = obj
            .get("relevant")
            .and_then(Value::as_str)
            .map(sanitize_text)
            .filter(|s| !s.is_empty())
        {
            field_obj.insert(
                "visibility".to_owned(),
                json!({ "expression": relevant, "dialect": "xlsform" }),
            );
        }

        let sv_type = map_xlsform_field(
            raw_type,
            obj,
            &mut field_obj,
            &choices,
            &mut active.option_labels,
            &field_key,
        );
        field_obj.insert("type".to_owned(), Value::String(sv_type.to_owned()));

        let is_title_candidate = required || sv_type == "text";
        active.push_field(field_key, Value::Object(field_obj), labels, is_title_candidate);
    }

    // Drain any unclosed repeat builders gracefully, then emit main form first.
    while builder_stack.len() > 1 {
        if let Some(finished) = builder_stack.pop() {
            repeat_forms.push(finished.finish(&raw_title, license));
        }
    }

    let mut forms = Vec::with_capacity(1 + repeat_forms.len());
    if let Some(main_builder) = builder_stack.pop() {
        forms.push(main_builder.finish(&raw_title, license));
    }
    forms.extend(repeat_forms);

    let summary_en = format!("{raw_title} (imported from XLSForm, SPDX: {license})");
    let mut summary_i18n = BTreeMap::new();
    for (tag, title_localized) in &main_name_i18n {
        if tag != "en" {
            summary_i18n.insert(tag.clone(), format!("{title_localized} (SPDX: {license})"));
        }
    }

    Ok(ConvertedTemplate {
        summary_en,
        summary_i18n,
        extracted_locales: extracted_locales.into_iter().collect(),
        forms,
    })
}

fn map_xlsform_field(
    raw_type: &str,
    obj: &Map<String, Value>,
    field_obj: &mut Map<String, Value>,
    choices: &BTreeMap<String, Vec<XlsChoice>>,
    option_labels: &mut BTreeMap<String, BTreeMap<String, BTreeMap<String, String>>>,
    field_key: &str,
) -> &'static str {
    let mut parts = raw_type.split_whitespace();
    let head = parts.next().unwrap_or_default().to_ascii_lowercase();
    let list_name = parts.next();

    match head.as_str() {
        "integer" | "int" => "integer",
        "decimal" => "number",
        "date" => "date",
        "datetime" | "date_time" => "datetime",
        "select_one" | "select_multiple" => {
            let mut opts = Vec::new();
            let mut opt_i18n = BTreeMap::new();
            if let Some(list) = list_name.and_then(|name| choices.get(name)) {
                for choice in list {
                    opts.push(choice.key.clone());
                    opt_i18n.insert(choice.key.clone(), choice.labels.clone());
                }
            }
            if opts.is_empty() {
                opts.push("other".to_owned());
            }
            field_obj.insert(
                "options".to_owned(),
                Value::Array(opts.into_iter().map(Value::String).collect()),
            );
            if !opt_i18n.is_empty() {
                option_labels.insert(field_key.to_owned(), opt_i18n);
            }
            if head == "select_one" {
                "single_select"
            } else {
                "multi_select"
            }
        }
        "geopoint" | "geotrace" | "geoshape" => "location",
        "image" => "image",
        "file" | "audio" | "video" => "attachment",
        "note" => {
            field_obj.insert("read_only".to_owned(), Value::Bool(true));
            field_obj.insert("display_note".to_owned(), Value::Bool(true));
            "textarea"
        }
        "calculate" => {
            if let Some(expr) = obj.get("calculation").and_then(Value::as_str) {
                field_obj.insert("formula".to_owned(), Value::String(sanitize_text(expr)));
            }
            "formula"
        }
        _ => "text",
    }
}
