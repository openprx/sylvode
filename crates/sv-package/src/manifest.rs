//! Manifest types and rules of `sv.package.v1`.

use std::collections::BTreeMap;

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::error::{ErrorCode, PackageError, Result};

/// The `schema` member every manifest must carry.
pub const SCHEMA_ID: &str = "sv.package.v1";

/// Maximum number of locale entries allowed in a display or i18n map.
pub const MAX_DISPLAY_LOCALES: usize = 32;
/// Maximum number of region entries allowed in a manifest.
pub const MAX_MANIFEST_REGIONS: usize = 16;
/// Maximum number of declared locale entries allowed in a manifest.
pub const MAX_MANIFEST_LOCALES: usize = 32;
/// Maximum number of external `locales/<bcp47>.json` bundle files in a package.
pub const MAX_LOCALE_BUNDLE_FILES: usize = 32;
/// Maximum uncompressed size of one external locale bundle file (256 KiB).
pub const MAX_LOCALE_BUNDLE_BYTES: u64 = 256 * 1024;
/// Maximum JSON object nesting depth for an external locale bundle file.
pub const MAX_LOCALE_JSON_DEPTH: usize = 8;

/// Canonical region codes accepted in `manifest.regions`.
pub const CANONICAL_REGIONS: &[&str] = &[
    "global", "cn", "eu", "na", "sea", "mena", "latam", "jp", "kr", "in", "anz", "uk", "af",
];

fn is_lang2(s: &str) -> bool {
    matches!(s.as_bytes(), [a, b] if a.is_ascii_lowercase() && b.is_ascii_lowercase())
}

fn is_script4(subtag: &str) -> bool {
    matches!(
        subtag.as_bytes(),
        [first, second, third, fourth]
            if first.is_ascii_uppercase()
                && second.is_ascii_lowercase()
                && third.is_ascii_lowercase()
                && fourth.is_ascii_lowercase()
    )
}

fn is_region_subtag(s: &str) -> bool {
    matches!(s.as_bytes(), [a, b] if a.is_ascii_uppercase() && b.is_ascii_uppercase())
        || matches!(
            s.as_bytes(),
            [a, b, c] if a.is_ascii_digit() && b.is_ascii_digit() && c.is_ascii_digit()
        )
}

/// Validates standard BCP-47 language tags: `xx`, `xx-XX`, `xx-Xxxx`, `xx-NNN`,
/// or `xx-Xxxx-(XX|NNN)` (e.g. `en`, `zh-TW`, `zh-Hans`, `es-419`).
#[must_use]
pub fn is_valid_bcp47_tag(tag: &str) -> bool {
    let mut parts = tag.split('-');
    let Some(lang) = parts.next() else {
        return false;
    };
    if !is_lang2(lang) {
        return false;
    }
    match (parts.next(), parts.next(), parts.next()) {
        (None, None, None) => true,
        (Some(second), None, None) => is_region_subtag(second) || is_script4(second),
        (Some(script), Some(region), None) => is_script4(script) && is_region_subtag(region),
        _ => false,
    }
}

/// Returns true if `region` is one of [`CANONICAL_REGIONS`].
#[must_use]
pub fn is_canonical_region(region: &str) -> bool {
    CANONICAL_REGIONS.contains(&region)
}

/// Returns true if `path` is a valid external locale bundle path `locales/<bcp47>.json`.
#[must_use]
pub fn is_locale_bundle_path(path: &str) -> bool {
    let Some(rest) = path.strip_prefix("locales/") else {
        return false;
    };
    let Some(tag) = rest.strip_suffix(".json") else {
        return false;
    };
    !tag.contains('/') && is_valid_bcp47_tag(tag)
}

/// Package kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Kind {
    /// Form templates.
    FormTemplate,
    /// Layouts and pages bound to existing forms.
    PageTemplate,
    /// Forms, layouts, pages and components.
    App,
    /// Components, layouts and binds.
    Plugin,
}

/// Publisher reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publisher {
    /// Publisher id (prefix of the package id).
    pub id: String,
    /// `ed25519:` + 32 hex.
    pub key_id: String,
}

/// Compatibility block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Compat {
    /// Minimum Sylvode version (semver).
    pub min: String,
    /// Layout schema id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    /// Form schema id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form_schema: Option<String>,
}

/// A bind: a form the installer resolves.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Bind {
    /// Always `form` in v1.
    pub kind: String,
    /// Package path of a form schema to create the form from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub create_from: Option<String>,
    /// Field key to C2 field type name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub requires_fields: BTreeMap<String, String>,
}

/// A requested capability: an explicit id, optionally with the bind its grant selector names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    /// Explicit capability id (C1 grammar; no wildcards or bundles).
    pub id: String,
    /// `$bind.<name>`: the proposed grant selector `{"form": <bound form id>}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub form: Option<String>,
}

/// An action a component exports (world `action`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionEntry {
    /// `^[a-z][a-z0-9_]{0,63}$`, unique among the actions.
    pub name: String,
    /// Always `action`.
    pub world: String,
    /// Package path of the component.
    pub component: String,
    /// Display label (i18n map).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<BTreeMap<String, String>>,
}

/// A field rule a component implements (world `field-rule`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleEntry {
    /// `^[a-z][a-z0-9_]{0,63}$`, unique among the rules.
    pub name: String,
    /// Always `field-rule`.
    pub world: String,
    /// Package path of the component.
    pub component: String,
    /// Stages the rule runs in: `normalize`, `validate`, `transform`.
    pub stages: Vec<String>,
    /// C2 field type names the rule applies to.
    pub field_types: Vec<String>,
    /// JSON schema of the rule's `config`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_schema: Option<serde_json::Value>,
}

/// A layout file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LayoutEntry {
    /// Layout key.
    pub key: String,
    /// Package path.
    pub path: String,
    /// Slots it is placed in.
    #[serde(default)]
    pub slots: Vec<String>,
}

/// A site page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PageEntry {
    /// Route.
    pub route: String,
    /// Layout key (one of `layouts`).
    pub layout: String,
    /// `visitor` or `operator`.
    pub audience: String,
    /// Navigation label (i18n map).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nav: Option<BTreeMap<String, String>>,
}

/// A site binding: maps a binding key on the installation's site to a form bind and its projection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SiteBindingEntry {
    /// `^[a-z][a-z0-9_]{0,39}$`, unique among `site_bindings` (matches `site_bindings.binding_key`).
    pub binding_key: String,
    /// Bind name (a key in `binds`).
    pub bind: String,
    /// Projection object (`visitor` / `operator` read, submit, update rules).
    pub projection: serde_json::Value,
}

/// A workflow state a template gives the project it creates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectState {
    /// `^[a-z][a-z0-9_]{0,31}$`, unique in the list.
    pub key: String,
    /// Display name (i18n map, `en` required).
    pub name: BTreeMap<String, String>,
    /// `unstarted`, `active`, `completed` or `cancelled`.
    pub category: String,
    /// Exactly one state is initial.
    #[serde(default)]
    pub initial: bool,
    /// `^#[0-9a-f]{6}$`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
}

/// A label a template creates in the workspace.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectLabel {
    /// Name (i18n map, `en` required).
    pub name: BTreeMap<String, String>,
    /// `^#[0-9a-f]{6}$`.
    pub color: String,
}

/// Project settings a built-in template applies when a project is created from it (never to an
/// existing project): type, workflow states and labels. Governance is not part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectBlock {
    /// An existing project type; the server checks that it exists.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_key: Option<String>,
    /// The full ordered workflow (2..24 states).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_states: Option<Vec<ProjectState>>,
    /// Labels (0..32).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<ProjectLabel>>,
}

/// The package manifest.
///
/// `custom_code` is deliberately not a field: the server computes it
/// ([`Manifest::computed_custom_code`]) and a manifest that carries it is refused as an unknown
/// field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Always [`SCHEMA_ID`].
    pub schema: String,
    /// Kind.
    pub kind: Kind,
    /// `<publisher>/<name>`.
    pub id: String,
    /// Semver version.
    pub version: String,
    /// Publisher.
    pub publisher: Publisher,
    /// Compatibility.
    pub sv: Compat,
    /// WIT package of the components, `sv:plugin@4.x.y`; required with actions or rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wit: Option<String>,
    /// Summary (i18n map, `en` required).
    pub summary: BTreeMap<String, String>,
    /// SPDX licence id.
    pub license: String,
    /// Binds by name.
    #[serde(default)]
    pub binds: BTreeMap<String, Bind>,
    /// Requested capabilities.
    #[serde(default)]
    pub requests: Vec<Request>,
    /// Actions.
    #[serde(default)]
    pub actions: Vec<ActionEntry>,
    /// Field rules.
    #[serde(default)]
    pub rules: Vec<RuleEntry>,
    /// Guest message codes to i18n text.
    #[serde(default)]
    pub messages: BTreeMap<String, BTreeMap<String, String>>,
    /// Layout files.
    #[serde(default)]
    pub layouts: Vec<LayoutEntry>,
    /// Site pages.
    #[serde(default)]
    pub pages: Vec<PageEntry>,
    /// Site bindings (form projections provisioned on the installation's site).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub site_bindings: Vec<SiteBindingEntry>,
    /// Required package ids.
    #[serde(default)]
    pub depends: Vec<String>,
    /// Project settings for create-from-template (kinds `form-template` and `app` only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectBlock>,
    /// Target regions (canonical region codes, max 16, no duplicates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub regions: Vec<String>,
    /// Supported BCP-47 locales (max 32, no duplicates).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub locales: Vec<String>,
    /// Content path to `sha256:<64 hex>`.
    pub files: BTreeMap<String, String>,
}

const MAX_LIST: usize = 128;
const MAX_TEXT: usize = 512;
const MAX_PROJECTION_BYTES: usize = 32_768;
const MAX_PROJECTION_DEPTH: usize = 8;
const MAX_PROJECTION_NODES: usize = 1024;
const MAX_SAFE_INT: i64 = 1 << 53;

fn bad(msg: impl Into<String>) -> PackageError {
    PackageError::new(ErrorCode::ManifestInvalid, msg)
}

/// `[a-z0-9][a-z0-9-]*` within a length range.
fn name_ok(s: &str, min: usize, max: usize) -> bool {
    let b = s.as_bytes();
    (min..=max).contains(&b.len())
        && b.first().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
}

/// C1's `package_key` grammar `^[a-z0-9][a-z0-9-]{0,38}/[a-z0-9][a-z0-9-]{0,63}$`; returns the
/// publisher part.
fn package_id_publisher(id: &str) -> Option<&str> {
    let (p, n) = id.split_once('/')?;
    (name_ok(p, 1, 39) && name_ok(n, 1, 64)).then_some(p)
}

fn hex_tail(s: &str, prefix: &str, len: usize) -> bool {
    s.strip_prefix(prefix)
        .is_some_and(|h| h.len() == len && h.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
}

fn is_digest(s: &str) -> bool {
    hex_tail(s, "sha256:", 64)
}

fn is_key_id(s: &str) -> bool {
    hex_tail(s, "ed25519:", 32)
}

fn ident(s: &str) -> bool {
    let mut c = s.chars();
    matches!(c.next(), Some(f) if f.is_ascii_lowercase())
        && c.all(|x| x.is_ascii_lowercase() || x.is_ascii_digit() || x == '_')
}

/// `^[a-z][a-z0-9_]{0,63}$`.
fn entry_name(s: &str) -> bool {
    s.len() <= 64 && ident(s)
}

/// `^[a-z][a-z0-9_]{0,39}$` (matches `site_bindings.binding_key`).
fn binding_key_ok(s: &str) -> bool {
    s.len() <= 40 && ident(s)
}

fn check_projection_value(val: &serde_json::Value, depth: usize, nodes: &mut usize) -> Result<()> {
    if depth > MAX_PROJECTION_DEPTH {
        return Err(bad("site_binding projection is nested too deeply"));
    }
    *nodes += 1;
    if *nodes > MAX_PROJECTION_NODES {
        return Err(bad("site_binding projection has too many entries"));
    }
    match val {
        serde_json::Value::Null | serde_json::Value::Bool(_) => Ok(()),
        serde_json::Value::Number(n) => {
            let ok = n.as_i64().is_some_and(|i| (-MAX_SAFE_INT..=MAX_SAFE_INT).contains(&i))
                || n.as_u64().is_some_and(|u| u <= MAX_SAFE_INT.unsigned_abs());
            if !ok {
                return Err(bad("site_binding projection numbers must be integers within +-2^53"));
            }
            Ok(())
        }
        serde_json::Value::String(s) => {
            if s.len() > MAX_TEXT || s.contains('\0') {
                return Err(bad("site_binding projection string is too long or contains NUL"));
            }
            Ok(())
        }
        serde_json::Value::Array(items) => {
            for item in items {
                check_projection_value(item, depth + 1, nodes)?;
            }
            Ok(())
        }
        serde_json::Value::Object(map) => {
            for (key, value) in map {
                if key.len() > 64 || key.contains('\0') {
                    return Err(bad("site_binding projection key is too long or contains NUL"));
                }
                check_projection_value(value, depth + 1, nodes)?;
            }
            Ok(())
        }
    }
}

/// Guest message codes `[a-z0-9_]{1,64}`.
fn message_code(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Layout keys and slot ids: dotted lower-case names.
fn dotted(s: &str, max: usize) -> bool {
    let b = s.as_bytes();
    !b.is_empty()
        && b.len() <= max
        && b.first().is_some_and(u8::is_ascii_lowercase)
        && b.iter()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-'))
}

fn route_ok(s: &str) -> bool {
    s.starts_with('/')
        && s.len() <= 200
        && !s.contains("//")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'_' | b'-' | b':' | b'.'))
        && s.split('/').all(|seg| seg != "." && seg != "..")
}

/// An i18n map: `en` present and non-empty, at most [`MAX_DISPLAY_LOCALES`] BCP-47 keys, bounded text.
fn check_i18n(what: &str, map: &BTreeMap<String, String>) -> Result<()> {
    if map.len() > MAX_DISPLAY_LOCALES {
        return Err(bad(format!("{what} lists more than {MAX_DISPLAY_LOCALES} locales")));
    }
    if map.get("en").is_none_or(|s| s.trim().is_empty()) {
        return Err(bad(format!("{what} needs a non-empty `en`")));
    }
    for (lang, text) in map {
        if !is_valid_bcp47_tag(lang) {
            return Err(bad(format!("{what}: bad language key `{lang}`")));
        }
        if text.len() > MAX_TEXT || text.chars().any(char::is_control) {
            return Err(bad(format!("{what}[{lang}] is too long or has control characters")));
        }
    }
    Ok(())
}

/// A text shown across the workspace: NFC, trimmed, no control or bidi-override characters.
fn display_text_ok(text: &str, max_chars: usize) -> bool {
    use unicode_normalization::is_nfc;
    let chars = text.chars().count();
    (1..=max_chars).contains(&chars)
        && text.trim() == text
        && is_nfc(text)
        && !text.chars().any(|c| c.is_control() || is_format_char(c))
}

/// Unicode general category Cf (format), plus the line and paragraph separators Zl and Zp: invisible
/// in a name that is shown across the workspace.
fn is_format_char(c: char) -> bool {
    matches!(
        u32::from(c),
        0x00AD
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x180E
            | 0x200B..=0x200F
            | 0x2028..=0x202E
            | 0x2060..=0x2064
            | 0x2066..=0x206F
            | 0xFEFF
            | 0xFFF9..=0xFFFB
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x1BCA0..=0x1BCA3
            | 0x1D173..=0x1D17A
            | 0xE0001
            | 0xE0020..=0xE007F
    )
}

/// An i18n map of a project block: at most [`MAX_DISPLAY_LOCALES`] BCP-47 keys, `en` present,
/// every value a display text of at most `max_chars`.
fn check_display_map(what: &str, map: &BTreeMap<String, String>, max_chars: usize) -> Result<()> {
    if map.len() > MAX_DISPLAY_LOCALES || !map.contains_key("en") || !map.keys().all(|lang| is_valid_bcp47_tag(lang)) {
        return Err(bad(format!(
            "{what}: needs `en` and at most {MAX_DISPLAY_LOCALES} BCP-47 language keys like en, zh-CN, zh-Hans or es-419"
        )));
    }
    if !map.values().all(|text| display_text_ok(text, max_chars)) {
        return Err(bad(format!(
            "{what}: a text is empty, too long, not NFC, untrimmed or has control characters"
        )));
    }
    Ok(())
}

fn type_key_ok(key: &str) -> bool {
    let mut chars = key.chars();
    key.len() <= 48
        && chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

fn colour_ok(colour: &str) -> bool {
    colour.len() == 7 && colour.starts_with('#') && colour[1..].bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn check_states(states: &[ProjectState]) -> Result<()> {
    if !(2..=24).contains(&states.len()) {
        return Err(bad("project.workflow_states needs 2 to 24 states"));
    }
    let mut keys = std::collections::BTreeSet::new();
    for state in states {
        let key_ok = state.key.len() <= 32
            && state.key.chars().next().is_some_and(|c| c.is_ascii_lowercase())
            && state
                .key
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
        if !key_ok || !keys.insert(state.key.as_str()) {
            return Err(bad(format!(
                "workflow state key `{}` is invalid or repeated",
                state.key
            )));
        }
        check_display_map(&format!("workflow state `{}` name", state.key), &state.name, 64)?;
        if !matches!(
            state.category.as_str(),
            "unstarted" | "active" | "completed" | "cancelled"
        ) {
            return Err(bad(format!("workflow state `{}`: bad category", state.key)));
        }
        if state.color.as_deref().is_some_and(|c| !colour_ok(c)) {
            return Err(bad(format!(
                "workflow state `{}`: color must be lower-case #rrggbb",
                state.key
            )));
        }
    }
    if states.iter().filter(|s| s.initial).count() != 1 {
        return Err(bad("exactly one workflow state must be initial"));
    }
    if !states.iter().any(|s| s.category == "completed") {
        return Err(bad("at least one workflow state must be completed"));
    }
    Ok(())
}

fn check_labels(labels: &[ProjectLabel]) -> Result<()> {
    if labels.len() > 32 {
        return Err(bad("project.labels lists more than 32 labels"));
    }
    let mut seen = std::collections::BTreeSet::new();
    for label in labels {
        check_display_map("label name", &label.name, 48)?;
        if !colour_ok(&label.color) {
            return Err(bad("label color must be lower-case #rrggbb"));
        }
        // The name in every language: the same text twice, in any case, would collide on the
        // workspace's `lower(name)` index. One label may repeat its own text across languages.
        let own: std::collections::BTreeSet<String> = label.name.values().map(|text| text.to_lowercase()).collect();
        if own.iter().any(|text| seen.contains(text)) {
            return Err(bad("a label name is repeated"));
        }
        seen.extend(own);
    }
    Ok(())
}

fn too_many(what: &str, n: usize) -> Result<()> {
    if n > MAX_LIST {
        Err(bad(format!("{what} lists more than {MAX_LIST} entries")))
    } else {
        Ok(())
    }
}

/// `sv:plugin@<major>.<minor>.<patch>` with major 4.
fn wit_ok(wit: &str) -> bool {
    wit.strip_prefix("sv:plugin@")
        .and_then(|v| Version::parse(v).ok())
        .is_some_and(|v| v.major == 4 && v.pre.is_empty() && v.build.is_empty())
}

/// Checks one request: an explicit capability id (dotted lower-case, no wildcards) and an
/// optional `$bind.<name>` hint that names a bind. C1 owns the catalogue and the `PLUGIN`
/// exposure check; the id is treated as an opaque string here.
fn check_request(req: &Request, binds: &BTreeMap<String, Bind>) -> Result<()> {
    let segs: Vec<&str> = req.id.split('.').collect();
    if segs.len() < 2 || segs.len() > 6 || !segs.iter().all(|s| ident(s)) {
        return Err(bad(format!("request `{}`: bad capability id", req.id)));
    }
    if let Some(form) = &req.form {
        let name = form
            .strip_prefix("$bind.")
            .ok_or_else(|| bad(format!("request `{}`: form must be `$bind.<name>`", req.id)))?;
        if !binds.contains_key(name) {
            return Err(bad(format!("request `{}`: `$bind.{name}` is not a bind", req.id)));
        }
    }
    Ok(())
}

impl Manifest {
    /// Whether the package carries custom code through its manifest: any action or rule. The
    /// server also counts a `custom-frame` layout node, which only the layout files show.
    #[must_use]
    pub const fn computed_custom_code(&self) -> bool {
        !self.actions.is_empty() || !self.rules.is_empty()
    }

    /// Checks every rule of C3 §4.1 that needs only the manifest.
    ///
    /// # Errors
    /// `manifest_invalid` with the first rule broken.
    pub fn validate(&self) -> Result<()> {
        if self.schema != SCHEMA_ID {
            return Err(bad("schema must be sv.package.v1"));
        }
        let publisher = package_id_publisher(&self.id).ok_or_else(|| bad("id does not match <publisher>/<name>"))?;
        if publisher != self.publisher.id {
            return Err(bad("id prefix must equal publisher.id"));
        }
        if !is_key_id(&self.publisher.key_id) {
            return Err(bad("publisher.key_id must be ed25519:<32 hex>"));
        }
        Version::parse(&self.version).map_err(|e| bad(format!("version is not semver: {e}")))?;
        Version::parse(&self.sv.min).map_err(|e| bad(format!("sv.min is not semver: {e}")))?;
        check_i18n("summary", &self.summary)?;
        if self.license.trim().is_empty() || self.license.len() > 128 {
            return Err(bad("license is required"));
        }
        let mut locale_files = 0usize;
        for (path, digest) in &self.files {
            crate::container::validate_entry_path(path)
                .map_err(|e| bad(format!("files key `{path}`: {}", e.message)))?;
            if path.starts_with("contents/") {
                // Standard content file.
            } else if is_locale_bundle_path(path) {
                locale_files += 1;
                if locale_files > MAX_LOCALE_BUNDLE_FILES {
                    return Err(bad(format!(
                        "files lists more than {MAX_LOCALE_BUNDLE_FILES} locale bundles"
                    )));
                }
            } else if path.starts_with("locales/") {
                return Err(bad(format!(
                    "files key `{path}` must be locales/<bcp47>.json with a valid BCP-47 tag"
                )));
            } else {
                return Err(bad(format!(
                    "files key `{path}` must be under contents/ or locales/<bcp47>.json"
                )));
            }
            if !is_digest(digest) {
                return Err(bad(format!("files digest of `{path}` must be sha256:<64 hex>")));
            }
        }
        self.check_regions_and_locales()?;
        too_many("binds", self.binds.len())?;
        too_many("requests", self.requests.len())?;
        too_many("actions", self.actions.len())?;
        too_many("rules", self.rules.len())?;
        too_many("messages", self.messages.len())?;
        too_many("layouts", self.layouts.len())?;
        too_many("pages", self.pages.len())?;
        too_many("site_bindings", self.site_bindings.len())?;
        too_many("depends", self.depends.len())?;
        self.check_kind()?;
        self.check_binds()?;
        self.check_components()?;
        self.check_layouts_and_pages()?;
        self.check_site_bindings()?;
        self.check_messages_and_depends()?;
        self.check_project()?;
        for r in &self.requests {
            check_request(r, &self.binds)?;
        }
        let mut seen = std::collections::BTreeSet::new();
        for r in &self.requests {
            if !seen.insert((&r.id, &r.form)) {
                return Err(bad(format!("request `{}` is listed twice", r.id)));
            }
        }
        Ok(())
    }

    fn check_regions_and_locales(&self) -> Result<()> {
        if self.regions.len() > MAX_MANIFEST_REGIONS {
            return Err(bad(format!("regions lists more than {MAX_MANIFEST_REGIONS} entries")));
        }
        let mut seen_regions = std::collections::BTreeSet::new();
        for region in &self.regions {
            if !is_canonical_region(region) {
                return Err(bad(format!("region `{region}` is not a canonical region code")));
            }
            if !seen_regions.insert(region.as_str()) {
                return Err(bad(format!("region `{region}` is listed twice")));
            }
        }
        if self.locales.len() > MAX_MANIFEST_LOCALES {
            return Err(bad(format!("locales lists more than {MAX_MANIFEST_LOCALES} entries")));
        }
        let mut seen_locales = std::collections::BTreeSet::new();
        for locale in &self.locales {
            if !is_valid_bcp47_tag(locale) {
                return Err(bad(format!("locale `{locale}` is not a valid BCP-47 tag")));
            }
            if !seen_locales.insert(locale.as_str()) {
                return Err(bad(format!("locale `{locale}` is listed twice")));
            }
        }
        Ok(())
    }

    fn check_kind(&self) -> Result<()> {
        let create_from = self.binds.values().any(|b| b.create_from.is_some());
        let code = !self.actions.is_empty() || !self.rules.is_empty();
        let forbid = |present: bool, what: &str| {
            if present {
                Err(bad(format!("{what} is not allowed in this kind")))
            } else {
                Ok(())
            }
        };
        if self.wit.is_some() || code {
            let wit = self
                .wit
                .as_deref()
                .ok_or_else(|| bad("wit is required with actions or rules"))?;
            if !wit_ok(wit) {
                return Err(bad("wit must be sv:plugin@4.<minor>.<patch>"));
            }
        }
        match self.kind {
            Kind::FormTemplate => {
                forbid(!self.layouts.is_empty(), "layouts")?;
                forbid(!self.pages.is_empty(), "pages")?;
                forbid(!self.site_bindings.is_empty(), "site_bindings")?;
                forbid(code, "actions or rules")?;
                forbid(!self.requests.is_empty(), "requests")?;
                forbid(!self.messages.is_empty(), "messages")?;
                if !create_from {
                    return Err(bad("a form-template needs a bind with create_from"));
                }
            }
            Kind::PageTemplate => {
                forbid(code, "actions or rules")?;
                forbid(!self.requests.is_empty(), "requests")?;
                forbid(!self.messages.is_empty(), "messages")?;
                forbid(create_from, "create_from")?;
                if self.layouts.is_empty() && self.pages.is_empty() {
                    return Err(bad("a page-template needs layouts or pages"));
                }
            }
            Kind::Plugin => {
                forbid(!self.pages.is_empty(), "pages")?;
                forbid(!self.site_bindings.is_empty(), "site_bindings")?;
                forbid(create_from, "create_from")?;
                if !code {
                    return Err(bad("a plugin needs actions or rules"));
                }
            }
            Kind::App => {}
        }
        if !self.requests.is_empty() && !code {
            return Err(bad("requests need actions or rules"));
        }
        Ok(())
    }

    fn listed(&self, path: &str, what: &str) -> Result<()> {
        if self.files.contains_key(path) {
            Ok(())
        } else {
            Err(bad(format!("{what} `{path}` is not in files")))
        }
    }

    fn check_binds(&self) -> Result<()> {
        for (name, b) in &self.binds {
            if !ident(name) {
                return Err(bad(format!("bind name `{name}` is not an identifier")));
            }
            if b.kind != "form" {
                return Err(bad(format!("bind `{name}`: kind must be form")));
            }
            if let Some(p) = &b.create_from {
                self.listed(p, "create_from")?;
            }
            if b.requires_fields.len() > 256 {
                return Err(bad(format!("bind `{name}` requires too many fields")));
            }
            for (field, ty) in &b.requires_fields {
                if !ident(ty) || !entry_name(field) {
                    return Err(bad(format!("bind `{name}`: bad requires_fields entry `{field}`")));
                }
            }
        }
        Ok(())
    }

    fn check_components(&self) -> Result<()> {
        let mut worlds: BTreeMap<&str, &str> = BTreeMap::new();
        let claim = |worlds: &BTreeMap<&'_ str, &'static str>, component: &'_ str, world: &'static str| -> Result<()> {
            self.listed(component, "component")?;
            match worlds.get(component) {
                Some(w) if *w != world => Err(bad(format!("component `{component}` serves two worlds"))),
                _ => Ok(()),
            }
        };
        let mut names = std::collections::BTreeSet::new();
        for a in &self.actions {
            if !entry_name(&a.name) || !names.insert(a.name.as_str()) {
                return Err(bad(format!("action name `{}` is invalid or repeated", a.name)));
            }
            if a.world != "action" {
                return Err(bad(format!("action `{}`: world must be `action`", a.name)));
            }
            if let Some(label) = &a.label {
                check_i18n("action label", label)?;
            }
            claim(&worlds, &a.component, "action")?;
            worlds.insert(&a.component, "action");
        }
        let mut names = std::collections::BTreeSet::new();
        for r in &self.rules {
            if !entry_name(&r.name) || !names.insert(r.name.as_str()) {
                return Err(bad(format!("rule name `{}` is invalid or repeated", r.name)));
            }
            if r.world != "field-rule" {
                return Err(bad(format!("rule `{}`: world must be `field-rule`", r.name)));
            }
            if r.stages.is_empty()
                || r.stages.len() > 3
                || r.stages
                    .iter()
                    .any(|s| !matches!(s.as_str(), "normalize" | "validate" | "transform"))
                || r.stages.iter().collect::<std::collections::BTreeSet<_>>().len() != r.stages.len()
            {
                return Err(bad(format!(
                    "rule `{}`: stages must be distinct values of normalize, validate, transform",
                    r.name
                )));
            }
            if r.field_types.is_empty() || r.field_types.len() > 32 || r.field_types.iter().any(|t| !ident(t)) {
                return Err(bad(format!("rule `{}`: bad field_types", r.name)));
            }
            claim(&worlds, &r.component, "field-rule")?;
            worlds.insert(&r.component, "field-rule");
        }
        Ok(())
    }

    fn check_layouts_and_pages(&self) -> Result<()> {
        let mut keys = std::collections::BTreeSet::new();
        for l in &self.layouts {
            if !dotted(&l.key, 128) || !keys.insert(l.key.as_str()) {
                return Err(bad(format!("layout key `{}` is invalid or repeated", l.key)));
            }
            self.listed(&l.path, "layout")?;
            if l.slots.len() > 16 || l.slots.iter().any(|s| !dotted(s, 64)) {
                return Err(bad(format!("layout `{}`: bad slots", l.key)));
            }
        }
        let mut routes = std::collections::BTreeSet::new();
        for p in &self.pages {
            if !route_ok(&p.route) || !routes.insert((p.route.as_str(), p.audience.as_str())) {
                return Err(bad(format!("page route `{}` is invalid or repeated", p.route)));
            }
            if !matches!(p.audience.as_str(), "visitor" | "operator") {
                return Err(bad(format!("page `{}`: audience must be visitor or operator", p.route)));
            }
            if !keys.contains(p.layout.as_str()) {
                return Err(bad(format!("page `{}` names unknown layout `{}`", p.route, p.layout)));
            }
            if let Some(nav) = &p.nav {
                check_i18n("page nav", nav)?;
            }
        }
        Ok(())
    }

    fn check_site_bindings(&self) -> Result<()> {
        let mut keys = std::collections::BTreeSet::new();
        for entry in &self.site_bindings {
            if !binding_key_ok(&entry.binding_key) || !keys.insert(entry.binding_key.as_str()) {
                return Err(bad(format!(
                    "site_binding key `{}` is invalid or repeated",
                    entry.binding_key
                )));
            }
            if !self.binds.contains_key(&entry.bind) {
                return Err(bad(format!(
                    "site_binding `{}` names unknown bind `{}`",
                    entry.binding_key, entry.bind
                )));
            }
            let Some(obj) = entry.projection.as_object() else {
                return Err(bad(format!(
                    "site_binding `{}`: projection must be a JSON object",
                    entry.binding_key
                )));
            };
            for (audience, value) in obj {
                if !matches!(audience.as_str(), "visitor" | "operator") || !value.is_object() {
                    return Err(bad(format!(
                        "site_binding `{}`: projection key `{audience}` must be visitor or operator object",
                        entry.binding_key
                    )));
                }
            }
            let size = serde_json::to_vec(&entry.projection).map_or(usize::MAX, |bytes| bytes.len());
            if size > MAX_PROJECTION_BYTES {
                return Err(bad(format!(
                    "site_binding `{}`: projection exceeds {MAX_PROJECTION_BYTES} bytes",
                    entry.binding_key
                )));
            }
            let mut nodes = 0;
            check_projection_value(&entry.projection, 0, &mut nodes)?;
        }
        Ok(())
    }

    fn check_project(&self) -> Result<()> {
        let Some(project) = &self.project else {
            return Ok(());
        };
        if !matches!(self.kind, Kind::FormTemplate | Kind::App) {
            return Err(bad("project is only allowed in a form-template or an app"));
        }
        if let Some(type_key) = &project.type_key
            && !type_key_ok(type_key)
        {
            return Err(bad("project.type_key must match ^[a-z][a-z0-9_]{0,47}$"));
        }
        if let Some(states) = &project.workflow_states {
            check_states(states)?;
        }
        if let Some(labels) = &project.labels {
            check_labels(labels)?;
        }
        Ok(())
    }

    fn check_messages_and_depends(&self) -> Result<()> {
        for (code, text) in &self.messages {
            if !message_code(code) {
                return Err(bad(format!("message code `{code}` must be [a-z0-9_]{{1,64}}")));
            }
            check_i18n("message", text)?;
        }
        for d in &self.depends {
            if package_id_publisher(d).is_none() {
                return Err(bad(format!("depends entry `{d}` is not a package id")));
            }
        }
        Ok(())
    }
}
