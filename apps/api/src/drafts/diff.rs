//! The before/after diff shown with a draft: one generic walk over two JSON documents, with a
//! small labeller for the arrays that carry identities (form `fields`, layout `children`).
//!
//! Pure functions, no database. Values whose object key names a secret are never emitted
//! (`null` with `redacted`). Everything copied into an entry is bounded: values, labels, path
//! segments and object keys are clipped, the entry list is capped by count and by serialized
//! size, and the summary counts stay complete.

use std::rc::Rc;

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::base::Before;
use crate::error::ApiError;

/// Entries one `changes` lists; further ones are counted only.
const MAX_ENTRIES: usize = 300;
const MAX_STRING_CHARS: usize = 256;
const MAX_ARRAY_ITEMS: usize = 20;
/// Keys of an object shown inside a value; further ones are dropped (`clipped`).
const MAX_OBJECT_KEYS: usize = 40;
/// Locales kept of an i18n label map: `en`, `zh` when present, then others up to this many.
const MAX_LABEL_LOCALES: usize = 4;
/// Room kept for the fixed keys of `changes` (summary, flags, key names) beyond base and context.
const ENVELOPE_BYTES: usize = 1024;
const PREFERRED_LOCALES: [&str; 2] = ["en", "zh"];
/// Serialized size of the whole `changes` value; entries stop at what is left of it.
const MAX_CHANGES_BYTES: usize = 512 * 1024;
/// Containers nested deeper than this inside a shown value are summarised.
const MAX_DEPTH: usize = 4;
/// Arrays longer than this are aligned by position, not by identity.
const MAX_ALIGNED: usize = 1000;
/// Redaction of a value by the name of its object key. Two rules, both case-insensitive:
/// - distinctive names match as substrings of the key without `_` and `-` (`api_key`, `apiKey`,
///   `client_secret`, `x-session-id` all hit);
/// - short or ambiguous names match only as a whole word of the key, where words are split at
///   `_`, `-`, `.`, spaces and camelCase humps, so `pin`, `otp` and `auth` hide `auth_code` or
///   `userPin` but not `author`, `mapping` or `shipping`.
const SECRET_SUBSTRINGS: [&str; 16] = [
    "secret",
    "password",
    "passwd",
    "passphrase",
    "passcode",
    "token",
    "apikey",
    "accesskey",
    "privatekey",
    "privkey",
    "credential",
    "cookie",
    "authorization",
    "sessionid",
    "pincode",
    "totp",
];
const SECRET_WORDS: [&str; 12] = [
    "pwd",
    "pw",
    "pass",
    "pin",
    "otp",
    "auth",
    "bearer",
    "salt",
    "session",
    "signature",
    "jwt",
    "cvv",
];
/// What a field of a `sensitive` type (the field-type descriptor's flag) hides: the values it is
/// configured with.
const SECRET_FIELD_PROPS: [&str; 3] = ["default", "options", "placeholder"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flavor {
    Form,
    Layout,
    Page,
    Package,
}

impl Flavor {
    /// What a top-level key of the document is called.
    const fn top_kind(self) -> &'static str {
        match self {
            Self::Page => "page",
            Self::Package => "package",
            Self::Form | Self::Layout => "prop",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
struct Where {
    kind: &'static str,
    name: Value,
}

#[derive(Debug, Serialize)]
struct Entry {
    path: String,
    op: &'static str,
    #[serde(rename = "where")]
    location: Vec<Where>,
    #[serde(skip_serializing_if = "Option::is_none")]
    old: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    new: Option<Value>,
    #[serde(skip_serializing_if = "is_false")]
    redacted: bool,
    #[serde(skip_serializing_if = "is_false")]
    clipped: bool,
}

#[allow(
    clippy::trivially_copy_pass_by_ref,
    reason = "serde's skip_serializing_if passes a reference"
)]
const fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Default, Serialize)]
struct Summary {
    added: u32,
    removed: u32,
    changed: u32,
}

/// One step of the walk, shared by every context below it, so descending costs nothing and a
/// label is built once.
#[derive(Debug)]
struct Link {
    parent: Option<Rc<Self>>,
    old: String,
    new: String,
    label: Option<Where>,
    clipped: bool,
}

/// Where the walk is: the chain of steps so far and whether the value here is secret.
#[derive(Debug, Clone, Default)]
struct Ctx {
    tail: Option<Rc<Link>>,
    sensitive: bool,
    /// At the document's top level, where keys are called by the flavor's kind.
    top: bool,
}

impl Ctx {
    fn root() -> Self {
        Self {
            top: true,
            ..Self::default()
        }
    }

    fn child(&self, old: &str, new: &str, label: Option<Where>, sensitive: bool) -> Self {
        let (old, old_clipped) = segment(old);
        let (new, new_clipped) = segment(new);
        Self {
            tail: Some(Rc::new(Link {
                parent: self.tail.clone(),
                old,
                new,
                label,
                clipped: old_clipped || new_clipped,
            })),
            sensitive: self.sensitive || sensitive,
            top: false,
        }
    }

    /// The pointer into the old or new document, the labels and whether a segment was clipped.
    fn trail(&self, old: bool) -> (String, Vec<Where>, bool) {
        let mut links = Vec::new();
        let mut next = self.tail.as_ref();
        while let Some(link) = next {
            links.push(link);
            next = link.parent.as_ref();
        }
        let mut path = String::new();
        let mut location = Vec::new();
        let mut clipped = false;
        for link in links.into_iter().rev() {
            path.push('/');
            path.push_str(if old { &link.old } else { &link.new });
            location.extend(link.label.clone());
            clipped |= link.clipped;
        }
        (path, location, clipped)
    }
}

/// The first `MAX_STRING_CHARS` characters of a text.
fn clip(text: &str) -> String {
    text.chars().take(MAX_STRING_CHARS).collect()
}

/// A pointer segment, escaped and clipped, and whether it was clipped.
fn segment(raw: &str) -> (String, bool) {
    let clipped = raw.chars().nth(MAX_STRING_CHARS).is_some();
    (escape(&clip(raw)), clipped)
}

fn escape(segment: &str) -> String {
    segment.replace('~', "~0").replace('/', "~1")
}

/// The words of a key, lowercased: split at anything that is not alphanumeric and at a lower to
/// upper case hump.
fn words(key: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut previous_lower = false;
    for c in key.chars() {
        if !c.is_alphanumeric() {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            previous_lower = false;
            continue;
        }
        if c.is_uppercase() && previous_lower && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        previous_lower = c.is_lowercase() || c.is_numeric();
        word.extend(c.to_lowercase());
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

pub fn sensitive_key(key: &str) -> bool {
    let plain: String = key
        .chars()
        .filter(|c| *c != '_' && *c != '-')
        .flat_map(char::to_lowercase)
        .collect();
    SECRET_SUBSTRINGS.iter().any(|secret| plain.contains(secret))
        || words(key).iter().any(|word| SECRET_WORDS.contains(&word.as_str()))
}

fn secret_field(object: &Map<String, Value>) -> bool {
    object
        .get("type")
        .and_then(Value::as_str)
        .and_then(crate::forms::types::field_type)
        .is_some_and(crate::forms::types::FieldType::sensitive)
}

/// The marker shown in place of a value under a sensitive key in a held write.
const HIDDEN_VALUE: &str = "[hidden value present]";
/// Live bearer token prefixes that must never be persisted inside a held write's review or replay
/// result, even when embedded inside a non-sensitive key such as a generated `curl` command.
const LIVE_TOKEN_PREFIXES: [&str; 4] = ["svu_", "svb_", "sylvode_at_", "sylvode_rt_"];

fn contains_live_token(text: &str) -> bool {
    LIVE_TOKEN_PREFIXES.iter().any(|prefix| text.contains(prefix))
}

/// A copy of `value` in which every non-null value under a sensitive-named key, or any string
/// carrying a live bearer token prefix, is replaced by a marker that says one was there. Used for a
/// held write's review and for the replay result, which must never persist a credential.
pub fn redact_held(value: &Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, inner)| {
                    if sensitive_key(key) && !inner.is_null() {
                        (key.clone(), Value::String(HIDDEN_VALUE.to_owned()))
                    } else {
                        (key.clone(), redact_held(inner))
                    }
                })
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.iter().map(redact_held).collect()),
        Value::String(text) if contains_live_token(text) => Value::String(HIDDEN_VALUE.to_owned()),
        other => other.clone(),
    }
}

/// The response spec of every draft kind: secret keys and the defaults, options and placeholders
/// of fields of a sensitive type are `null`, by the same rule `changes` applies. The review digest
/// is computed over the stored spec, not this copy.
pub(super) fn redact_spec(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let secret = secret_field(map);
            Value::Object(
                map.iter()
                    .map(|(key, inner)| {
                        if sensitive_key(key) || (secret && SECRET_FIELD_PROPS.contains(&key.as_str())) {
                            (key.clone(), Value::Null)
                        } else {
                            (key.clone(), redact_spec(inner))
                        }
                    })
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_spec).collect()),
        other => other.clone(),
    }
}

/// A label from a string or an i18n map, clipped: the map keeps `en`, `zh` and a few others.
fn text_of(value: Option<&Value>) -> Option<Value> {
    match value {
        Some(Value::String(text)) if !text.is_empty() => Some(Value::String(clip(text))),
        Some(Value::Object(map)) if !map.is_empty() && map.values().all(Value::is_string) => {
            let preferred = PREFERRED_LOCALES.iter().filter_map(|lang| map.get_key_value(*lang));
            let others = map
                .iter()
                .filter(|(lang, _)| !PREFERRED_LOCALES.contains(&lang.as_str()));
            Some(Value::Object(
                preferred
                    .chain(others)
                    .take(MAX_LABEL_LOCALES)
                    .map(|(lang, text)| (clip(lang), Value::String(clip(text.as_str().unwrap_or_default()))))
                    .collect(),
            ))
        }
        _ => None,
    }
}

/// What a form field is called: its label, else its key.
fn field_label(element: &Value, index: usize) -> Value {
    text_of(element.get("label"))
        .or_else(|| text_of(element.get("key")))
        .or_else(|| text_of(element.get("field_id")))
        .unwrap_or_else(|| json!(format!("#{}", index + 1)))
}

/// What a layout node is called: its type and its title or label.
fn node_label(element: &Value, index: usize) -> Value {
    let kind = element
        .get("type")
        .and_then(Value::as_str)
        .map_or_else(|| format!("#{}", index + 1), clip);
    let props = element.get("props");
    let title = text_of(props.and_then(|props| props.get("title")))
        .or_else(|| text_of(props.and_then(|props| props.get("label"))));
    match title {
        Some(Value::String(title)) => json!(clip(&format!("{kind}: {title}"))),
        Some(Value::Object(map)) => Value::Object(
            map.into_iter()
                .map(|(lang, title)| {
                    let text = format!("{kind}: {}", title.as_str().unwrap_or_default());
                    (lang, json!(clip(&text)))
                })
                .collect(),
        ),
        _ => json!(kind),
    }
}

/// The label of an element of the array under `key`, or of the layout root node.
fn element_label(key: &str, element: &Value, index: usize) -> Where {
    match key {
        "fields" => Where {
            kind: "field",
            name: field_label(element, index),
        },
        "children" | "root" => Where {
            kind: "node",
            name: node_label(element, index),
        },
        _ => Where {
            kind: "prop",
            name: json!(index.to_string()),
        },
    }
}

/// The identity of an element of the array under `key`: what aligns it with its counterpart.
fn identity(key: &str, element: &Value) -> Option<String> {
    match key {
        "fields" => element
            .get("field_id")
            .and_then(Value::as_str)
            .map(|id| format!("id:{id}"))
            .or_else(|| {
                element
                    .get("key")
                    .and_then(Value::as_str)
                    .map(|key| format!("key:{key}"))
            }),
        "children" => {
            let kind = element.get("type").and_then(Value::as_str)?;
            let props = element.get("props");
            let title = props
                .and_then(|props| props.get("title"))
                .or_else(|| props.and_then(|props| props.get("label")))
                .map(Value::to_string)
                .unwrap_or_default();
            Some(format!("{kind}|{title}"))
        }
        _ => None,
    }
}

/// A value as it is shown: what the reviewer may see of it.
struct Shown {
    value: Value,
    redacted: bool,
    clipped: bool,
}

fn show(value: &Value, sensitive: bool, form: bool) -> Shown {
    if sensitive {
        return Shown {
            value: Value::Null,
            redacted: true,
            clipped: false,
        };
    }
    let mut shown = Shown {
        value: Value::Null,
        redacted: false,
        clipped: false,
    };
    shown.value = clean(value, 0, form, &mut shown.redacted, &mut shown.clipped);
    shown
}

fn clean(value: &Value, depth: usize, form: bool, redacted: &mut bool, clipped: &mut bool) -> Value {
    match value {
        Value::String(text) if text.chars().count() > MAX_STRING_CHARS => {
            *clipped = true;
            Value::String(text.chars().take(MAX_STRING_CHARS).collect())
        }
        Value::Array(items) => {
            if depth >= MAX_DEPTH {
                *clipped = true;
                return Value::String(format!("[{} items]", items.len()));
            }
            if items.len() > MAX_ARRAY_ITEMS {
                *clipped = true;
            }
            Value::Array(
                items
                    .iter()
                    .take(MAX_ARRAY_ITEMS)
                    .map(|item| clean(item, depth + 1, form, redacted, clipped))
                    .collect(),
            )
        }
        Value::Object(map) => {
            if depth >= MAX_DEPTH {
                *clipped = true;
                return Value::String(format!("{{{} keys}}", map.len()));
            }
            if map.len() > MAX_OBJECT_KEYS {
                *clipped = true;
            }
            let secret = form && secret_field(map);
            Value::Object(
                map.iter()
                    .take(MAX_OBJECT_KEYS)
                    .map(|(key, inner)| {
                        if key.chars().nth(MAX_STRING_CHARS).is_some() {
                            *clipped = true;
                        }
                        let shown = clip(key);
                        if sensitive_key(key) || (secret && SECRET_FIELD_PROPS.contains(&key.as_str())) {
                            *redacted = true;
                            (shown, Value::Null)
                        } else {
                            (shown, clean(inner, depth + 1, form, redacted, clipped))
                        }
                    })
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

struct Walk {
    flavor: Flavor,
    entries: Vec<Entry>,
    summary: Summary,
    truncated: bool,
    /// Serialized bytes the entries may still take.
    budget: usize,
}

impl Walk {
    const fn new(flavor: Flavor, budget: usize) -> Self {
        Self {
            flavor,
            budget,
            entries: Vec::new(),
            summary: Summary {
                added: 0,
                removed: 0,
                changed: 0,
            },
            truncated: false,
        }
    }

    fn push(&mut self, ctx: &Ctx, op: &'static str, old: Option<&Value>, new: Option<&Value>) {
        match op {
            "added" => self.summary.added += 1,
            "removed" => self.summary.removed += 1,
            _ => self.summary.changed += 1,
        }
        if self.truncated || self.entries.len() >= MAX_ENTRIES {
            self.truncated = true;
            return;
        }
        let form = self.flavor == Flavor::Form;
        let old = old.map(|value| show(value, ctx.sensitive, form));
        let new = new.map(|value| show(value, ctx.sensitive, form));
        let redacted =
            old.as_ref().is_some_and(|shown| shown.redacted) || new.as_ref().is_some_and(|shown| shown.redacted);
        let (path, location, path_clipped) = ctx.trail(op == "removed");
        let clipped = path_clipped
            || old.as_ref().is_some_and(|shown| shown.clipped)
            || new.as_ref().is_some_and(|shown| shown.clipped);
        let entry = Entry {
            path,
            op,
            location,
            old: old.map(|shown| shown.value),
            new: new.map(|shown| shown.value),
            redacted,
            clipped,
        };
        // One byte for the separating comma.
        let size = serde_json::to_vec(&entry).map_or(usize::MAX, |bytes| bytes.len().saturating_add(1));
        if size > self.budget {
            self.truncated = true;
            return;
        }
        self.budget -= size;
        self.entries.push(entry);
    }

    /// The context of the value under `key` of an object.
    fn key_ctx(&self, ctx: &Ctx, key: &str, secret_parent: bool, value: &Value) -> Ctx {
        let label = if matches!(key, "props" | "fields" | "children") {
            None
        } else if key == "root" && value.is_object() {
            Some(element_label("root", value, 0))
        } else if ctx.top {
            Some(Where {
                kind: self.flavor.top_kind(),
                name: json!(clip(key)),
            })
        } else {
            Some(Where {
                kind: "prop",
                name: json!(clip(key)),
            })
        };
        let sensitive = sensitive_key(key) || (secret_parent && SECRET_FIELD_PROPS.contains(&key));
        ctx.child(key, key, label, sensitive)
    }

    fn diff(&mut self, ctx: &Ctx, key: &str, before: &Value, after: &Value) {
        if before == after {
            return;
        }
        match (before, after) {
            (Value::Object(old), Value::Object(new)) => self.diff_objects(ctx, old, new),
            (Value::Array(old), Value::Array(new)) => self.diff_arrays(ctx, key, old, new),
            _ => self.push(ctx, "changed", Some(before), Some(after)),
        }
    }

    fn diff_objects(&mut self, ctx: &Ctx, old: &Map<String, Value>, new: &Map<String, Value>) {
        let secret = self.flavor == Flavor::Form && (secret_field(old) || secret_field(new));
        for (key, after) in new {
            let inner = self.key_ctx(ctx, key, secret, after);
            match old.get(key) {
                Some(before) => self.diff(&inner, key, before, after),
                None if after.is_null() => {}
                None => self.push(&inner, "added", None, Some(after)),
            }
        }
        for (key, before) in old {
            if !new.contains_key(key) && !before.is_null() {
                let inner = self.key_ctx(ctx, key, secret, before);
                self.push(&inner, "removed", Some(before), None);
            }
        }
    }

    fn diff_arrays(&mut self, ctx: &Ctx, key: &str, old: &[Value], new: &[Value]) {
        let ids = (old.len() <= MAX_ALIGNED && new.len() <= MAX_ALIGNED)
            .then(|| {
                let old_ids: Option<Vec<String>> = old.iter().map(|item| identity(key, item)).collect();
                let new_ids: Option<Vec<String>> = new.iter().map(|item| identity(key, item)).collect();
                old_ids.zip(new_ids)
            })
            .flatten();
        let pairs = match ids {
            Some((old_ids, new_ids)) => align(&old_ids, &new_ids),
            None => positional(old.len(), new.len()),
        };
        for (before, after) in pairs {
            let old_item = before.and_then(|i| old.get(i).map(|item| (i, item)));
            let new_item = after.and_then(|j| new.get(j).map(|item| (j, item)));
            match (old_item, new_item) {
                (Some((i, was)), Some((j, now))) => {
                    let label = element_label(key, now, j);
                    let inner = ctx.child(&i.to_string(), &j.to_string(), Some(label), false);
                    self.diff(&inner, "", was, now);
                }
                (Some((i, was)), None) => {
                    let label = element_label(key, was, i);
                    let inner = ctx.child(&i.to_string(), &i.to_string(), Some(label), false);
                    self.push(&inner, "removed", Some(was), None);
                }
                (None, Some((j, now))) => {
                    let label = element_label(key, now, j);
                    let inner = ctx.child(&j.to_string(), &j.to_string(), Some(label), false);
                    self.push(&inner, "added", None, Some(now));
                }
                (None, None) => {}
            }
        }
    }

    /// With nothing to compare with: one `added` entry per identity-bearing element (each field,
    /// each node) carrying its own properties, and one per other top-level property.
    fn outline(&mut self, ctx: &Ctx, document: &Value) {
        let Value::Object(map) = document else {
            self.push(ctx, "added", None, Some(document));
            return;
        };
        for (key, value) in map {
            let inner = self.key_ctx(ctx, key, false, value);
            match value {
                Value::Array(items) if key == "fields" && items.iter().all(Value::is_object) => {
                    self.outline_elements(&inner, key, items);
                }
                Value::Object(_) if key == "root" && value.get("type").is_some() => {
                    self.outline_element(&inner, key, value);
                }
                Value::Object(_) if key == "layout_spec" && self.flavor == Flavor::Page => {
                    let nested = Ctx { top: false, ..inner };
                    self.outline(&nested, value);
                }
                _ => self.push(&inner, "added", None, Some(value)),
            }
        }
    }

    fn outline_elements(&mut self, ctx: &Ctx, key: &str, items: &[Value]) {
        for (index, item) in items.iter().enumerate() {
            let inner = ctx.child(
                &index.to_string(),
                &index.to_string(),
                Some(element_label(key, item, index)),
                false,
            );
            self.outline_element(&inner, key, item);
        }
    }

    /// The element without its children, then its children.
    fn outline_element(&mut self, ctx: &Ctx, key: &str, element: &Value) {
        let children_key = if key == "fields" { "fields" } else { "children" };
        let own = match element {
            Value::Object(map) => Value::Object(
                map.iter()
                    .filter(|(name, _)| name.as_str() != children_key)
                    .map(|(name, value)| (name.clone(), value.clone()))
                    .collect(),
            ),
            other => other.clone(),
        };
        self.push(ctx, "added", None, Some(&own));
        if let Some(children) = element.get(children_key).and_then(Value::as_array) {
            let nested = ctx.child(children_key, children_key, None, false);
            self.outline_elements(&nested, children_key, children);
        }
    }
}

/// Pairs of indexes by position.
fn positional(old: usize, new: usize) -> Vec<(Option<usize>, Option<usize>)> {
    (0..old.max(new))
        .map(|index| ((index < old).then_some(index), (index < new).then_some(index)))
        .collect()
}

#[allow(
    clippy::indexing_slicing,
    reason = "every index is bounded by the loop over the same slices or the table's own dimensions"
)]
/// Pairs of indexes aligned by identity: the longest common subsequence of the keys pairs the
/// elements that are still there; the rest are removed or added, in document order.
fn align(old: &[String], new: &[String]) -> Vec<(Option<usize>, Option<usize>)> {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let suffix = old[prefix..]
        .iter()
        .rev()
        .zip(new[prefix..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    let (old_mid, new_mid) = (&old[prefix..old.len() - suffix], &new[prefix..new.len() - suffix]);
    let width = new_mid.len() + 1;
    let mut table = vec![0_u32; (old_mid.len() + 1) * width];
    for i in (0..old_mid.len()).rev() {
        for j in (0..new_mid.len()).rev() {
            table[i * width + j] = if old_mid[i] == new_mid[j] {
                table[(i + 1) * width + j + 1] + 1
            } else {
                table[(i + 1) * width + j].max(table[i * width + j + 1])
            };
        }
    }
    let mut pairs: Vec<(Option<usize>, Option<usize>)> = (0..prefix).map(|i| (Some(i), Some(i))).collect();
    let (mut i, mut j) = (0, 0);
    while i < old_mid.len() || j < new_mid.len() {
        if i < old_mid.len() && j < new_mid.len() && old_mid[i] == new_mid[j] {
            pairs.push((Some(prefix + i), Some(prefix + j)));
            i += 1;
            j += 1;
        } else if j >= new_mid.len() || (i < old_mid.len() && table[(i + 1) * width + j] >= table[i * width + j + 1]) {
            pairs.push((Some(prefix + i), None));
            i += 1;
        } else {
            pairs.push((None, Some(prefix + j)));
            j += 1;
        }
    }
    pairs.extend((0..suffix).map(|k| (Some(old.len() - suffix + k), Some(new.len() - suffix + k))));
    pairs
}

/// `Draft.changes` of contract C3 section 7: what the spec changes against its before. `None` for
/// a kind that has no review yet.
pub(super) fn changes(kind: &str, before: &Before, spec: &Value) -> Result<Option<Value>, ApiError> {
    let flavor = match kind {
        super::prepare::KIND_FORM_SCHEMA => Flavor::Form,
        super::prepare::KIND_LAYOUT => Flavor::Layout,
        super::prepare::KIND_SITE_PAGE => Flavor::Page,
        super::prepare::KIND_PACKAGE_UPLOAD => Flavor::Package,
        _ => return Ok(None),
    };
    let base = before.view()?;
    let context = before.context.as_ref();
    let size_of = |value: &Value| serde_json::to_vec(value).map_or(usize::MAX, |bytes| bytes.len());
    // What the envelope takes (base, context, summary, keys) comes off the budget first.
    let overhead = size_of(&base)
        .saturating_add(context.map_or(0, size_of))
        .saturating_add(ENVELOPE_BYTES);
    let mut walk = Walk::new(flavor, MAX_CHANGES_BYTES.saturating_sub(overhead));
    let root = Ctx::root();
    match &before.value {
        Some(old) => walk.diff(&root, "", old, spec),
        None => walk.outline(&root, spec),
    }
    let mut changes = Map::new();
    changes.insert("base".to_owned(), base);
    changes.insert(
        "summary".to_owned(),
        serde_json::to_value(&walk.summary).map_err(|_| ApiError::internal())?,
    );
    changes.insert(
        "entries".to_owned(),
        serde_json::to_value(&walk.entries).map_err(|_| ApiError::internal())?,
    );
    changes.insert("truncated".to_owned(), Value::Bool(walk.truncated));
    if let Some(context) = context {
        changes.insert("context".to_owned(), context.clone());
    }
    Ok(Some(Value::Object(changes)))
}

#[cfg(test)]
mod held_tests {
    use super::redact_held;
    use serde_json::json;

    /// What a replay stored or a review shows never carries a value under a credential-named key,
    /// and says a value was there.
    #[test]
    fn a_credential_named_value_is_replaced_by_a_marker_at_any_depth() {
        let redacted = redact_held(&json!({
            "status": 200,
            "body": {"data": {"token": "svb_abc", "items": [{"api_key": "k", "name": "n"}], "password": null}}
        }));
        assert_eq!(redacted["body"]["data"]["token"], json!("[hidden value present]"));
        assert_eq!(
            redacted["body"]["data"]["items"][0]["api_key"],
            json!("[hidden value present]")
        );
        assert_eq!(redacted["body"]["data"]["items"][0]["name"], json!("n"));
        assert!(redacted["body"]["data"]["password"].is_null());
        assert_eq!(redacted["status"], json!(200));
    }

    /// Even under a non-sensitive key like `curl`, any string containing a live bearer token prefix
    /// (`svu_`, `svb_`, `sylvode_at_`, `sylvode_rt_`) is replaced with the hidden marker.
    #[test]
    fn live_token_prefixes_under_non_sensitive_keys_are_redacted() {
        let redacted = redact_held(&json!({
            "curl": "curl -H 'X-Upload-Token: svu_deadbeef1234' https://example.com/upload",
            "bot_hint": "Authorization: Bearer svb_live_secret",
            "oauth_at": "sylvode_at_abc123",
            "oauth_rt": "sylvode_rt_xyz789",
            "notes": ["plain text", "contains svu_embedded"],
            "safe": "regular text without credentials"
        }));
        assert_eq!(redacted["curl"], json!("[hidden value present]"));
        assert_eq!(redacted["bot_hint"], json!("[hidden value present]"));
        assert_eq!(redacted["oauth_at"], json!("[hidden value present]"));
        assert_eq!(redacted["oauth_rt"], json!("[hidden value present]"));
        assert_eq!(redacted["notes"][0], json!("plain text"));
        assert_eq!(redacted["notes"][1], json!("[hidden value present]"));
        assert_eq!(redacted["safe"], json!("regular text without credentials"));
    }
}
