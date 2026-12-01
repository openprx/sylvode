//! What a draft is compared with: the "before" of its review. Every kind either recorded a base
//! when it was written (a form's schema version, a site page's values and layout version) or can
//! read what it would change (the occupants of a slot, the newest version of a package, the
//! site title). The before is read, never locked, and the digest of the review covers it, so an
//! approval of one digest never applies over a before the reviewer did not see.

use sea_orm::ConnectionTrait;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sv_layout::SlotKind;
use uuid::Uuid;

use super::{
    prepare::{
        FormTarget, KIND_BOT_WRITE, KIND_FORM_SCHEMA, KIND_LAYOUT, KIND_PACKAGE_UPLOAD, KIND_SITE_PAGE,
        LayoutTarget, PackageUploadTarget,
    },
    store,
};
use crate::{
    error::ApiError,
    layouts::{access::ScopeKind, apply::draft_slot},
    site::drafts::{Base, PageTarget, live_before},
};

/// How the before stands against what the draft was written on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum State {
    /// Compared with the version the draft was written on, which is still the live one.
    Unchanged,
    /// The base moved on; the diff is still against the base the draft was written on.
    Moved,
    /// The base is gone; the diff is against the live state if there is one.
    Missing,
    /// Nothing to compare with, or nothing the draft recorded.
    None,
}

/// What the diff was taken against.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Compared {
    Base,
    Live,
    Nothing,
}

/// The part of the before that the review digest binds.
#[derive(Debug, Clone)]
pub(super) struct Binding {
    state: &'static str,
    digest: Option<String>,
}

impl Default for Binding {
    fn default() -> Self {
        Self {
            state: "none",
            digest: None,
        }
    }
}

impl Binding {
    pub(super) fn to_value(&self) -> Value {
        json!({ "state": self.state, "digest": self.digest })
    }
}

/// The before of one draft.
#[derive(Debug, Clone)]
pub(super) struct Before {
    pub(super) state: State,
    pub(super) compared_with: Compared,
    /// The form schema version the draft was written on.
    pub(super) version: Option<i32>,
    /// The form schema version now.
    pub(super) current_version: Option<i32>,
    /// What the live side is called (the package version compared with).
    pub(super) label: Option<String>,
    /// The document the spec is diffed against; `None` when there is nothing to compare with.
    pub(super) value: Option<Value>,
    /// What the digest covers: the before document, or for a layout who occupies its slot.
    bound: Value,
    /// Layout only: where the layout would go.
    pub(super) context: Option<Value>,
}

impl Before {
    const fn nothing(state: State) -> Self {
        Self {
            state,
            compared_with: Compared::Nothing,
            version: None,
            current_version: None,
            label: None,
            value: None,
            bound: Value::Null,
            context: None,
        }
    }

    fn with_value(state: State, compared_with: Compared, value: Value) -> Self {
        Self {
            bound: value.clone(),
            value: Some(value),
            ..Self::nothing(state).compared(compared_with)
        }
    }

    const fn compared(mut self, compared_with: Compared) -> Self {
        self.compared_with = compared_with;
        self
    }

    const fn state_name(&self) -> &'static str {
        match self.state {
            State::Unchanged => "unchanged",
            State::Moved => "moved",
            State::Missing => "missing",
            State::None => "none",
        }
    }

    fn digest(&self) -> Result<Option<String>, ApiError> {
        if self.bound.is_null() {
            return Ok(None);
        }
        let bytes = serde_jcs::to_vec(&self.bound).map_err(|_| ApiError::internal())?;
        Ok(Some(format!("sha256:{}", hex::encode(Sha256::digest(bytes)))))
    }

    /// The state and digest the review digest covers.
    pub(super) fn binding(&self) -> Result<Binding, ApiError> {
        Ok(Binding {
            state: self.state_name(),
            digest: self.digest()?,
        })
    }

    /// `base` of `Draft.changes` (contract C3 section 7).
    pub(super) fn view(&self) -> Result<Value, ApiError> {
        let mut view = json!({
            "state": self.state_name(),
            "compared_with": self.compared_with,
            "digest": self.digest()?,
        });
        if let Some(object) = view.as_object_mut() {
            for (key, value) in [
                ("version", self.version.map(Value::from)),
                ("current_version", self.current_version.map(Value::from)),
                ("label", self.label.clone().map(Value::from)),
            ] {
                if let Some(value) = value {
                    object.insert(key.to_owned(), value);
                }
            }
        }
        Ok(view)
    }
}

/// Reads the before of a draft of `kind` against the state now. A target that does not parse (a
/// stored draft always did) and a kind with no review yet have no before.
pub(super) async fn load_before(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Option<Uuid>,
    kind: &str,
    target: &Value,
    spec: &Value,
) -> Result<Before, ApiError> {
    match kind {
        KIND_FORM_SCHEMA => match (serde_json::from_value::<FormTarget>(target.clone()), project_id) {
            (Ok(target), Some(project_id)) => form(db, project_id, &target).await,
            _ => Ok(Before::nothing(State::None)),
        },
        KIND_LAYOUT => match serde_json::from_value::<LayoutTarget>(target.clone()) {
            Ok(target) => layout(db, &target).await,
            Err(_) => Ok(Before::nothing(State::None)),
        },
        KIND_SITE_PAGE => match (serde_json::from_value::<PageTarget>(target.clone()), project_id) {
            (Ok(target), Some(project_id)) => site_page(db, workspace_id, project_id, &target, spec).await,
            _ => Ok(Before::nothing(State::None)),
        },
        KIND_PACKAGE_UPLOAD => match serde_json::from_value::<PackageUploadTarget>(target.clone()) {
            Ok(target) => package(db, workspace_id, &target).await,
            Err(_) => Ok(Before::nothing(State::None)),
        },
        // A held write has nothing to compare with; the digest binds its target.
        KIND_BOT_WRITE => {
            let mut before = Before::nothing(State::None);
            before.bound = target.clone();
            Ok(before)
        }
        _ => Ok(Before::nothing(State::None)),
    }
}

/// A form update is compared with the schema version the draft was written on; a new form has
/// nothing to compare with. When the form moved on, the base version is still what is shown.
async fn form(db: &impl ConnectionTrait, project_id: Uuid, target: &FormTarget) -> Result<Before, ApiError> {
    let Some(form_id) = target.form_id else {
        return Ok(Before::nothing(State::None));
    };
    let Some((current, live)) = store::form_live(db, form_id, project_id).await? else {
        return Ok(Before::nothing(State::Missing));
    };
    let mut before = match target.base_schema_version {
        Some(base) if base == current => Before::with_value(State::Unchanged, Compared::Base, live),
        Some(base) => store::form_version_schema(db, form_id, base).await?.map_or_else(
            || Before::with_value(State::Missing, Compared::Live, live),
            |schema| Before::with_value(State::Moved, Compared::Base, schema),
        ),
        None => Before::with_value(State::Missing, Compared::Live, live),
    };
    before.version = target.base_schema_version;
    before.current_version = Some(current);
    Ok(before)
}

/// A layout draft adds a layout next to the occupants of its slot: nothing to diff, but the
/// occupants are shown and the digest covers them, so a slot that filled meanwhile makes the
/// reviewed digest stale.
async fn layout(db: &impl ConnectionTrait, target: &LayoutTarget) -> Result<Before, ApiError> {
    let occupants = store::slot_occupants(db, &target.slot_id, &target.scope_kind, target.scope_id).await?;
    let capacity = ScopeKind::parse(&target.scope_kind)
        .and_then(|kind| draft_slot(&target.slot_id, kind))
        .ok()
        .and_then(|slot| match slot.kind {
            SlotKind::Single => Some(1),
            SlotKind::List => Some(slot.max_entries),
            SlotKind::Keyed => None,
        });
    let mut before = Before::nothing(State::None);
    before.bound = json!({
        "occupants": occupants.iter().map(|(layout, version)| json!({ "layout_id": layout, "version": version })).collect::<Vec<_>>(),
    });
    before.context = Some(json!({
        "slot_id": target.slot_id,
        "enabled_in_slot": occupants.len(),
        "capacity": capacity,
    }));
    Ok(before)
}

async fn site_page(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
    target: &PageTarget,
    spec: &Value,
) -> Result<Before, ApiError> {
    let live = live_before(db, workspace_id, project_id, target, spec).await?;
    let (state, compared_with) = match live.base {
        Some(Base::Unchanged) => (State::Unchanged, Compared::Base),
        Some(Base::Changed) => (State::Moved, Compared::Live),
        Some(Base::Missing) => (State::Missing, Compared::Nothing),
        None if live.value.is_some() => (State::None, Compared::Live),
        None => (State::None, Compared::Nothing),
    };
    Ok(live.value.map_or_else(
        || Before::nothing(state),
        |value| Before::with_value(state, compared_with, value),
    ))
}

/// A package upload is compared with the newest package of the same key in the workspace.
async fn package(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    target: &PackageUploadTarget,
) -> Result<Before, ApiError> {
    Ok(
        match store::latest_package(db, workspace_id, &target.package_key).await? {
            Some(stored) => {
                let mut before = Before::with_value(State::Unchanged, Compared::Live, stored.value);
                before.label = Some(stored.version);
                before
            }
            None => Before::nothing(State::None),
        },
    )
}
