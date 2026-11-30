//! Protocol 3 background subscriptions and approved notice templates.
use super::{ManifestV3, Profile, Slot, invalid, is_key, valid_label};
use crate::error::ApiError;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subscription {
    pub id: String,
    pub read: String,
    pub on: Vec<String>,
    pub fields: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub en: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zh: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub id: String,
    pub en: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub zh: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventKind {
    pub key: String,
    pub subscription: String,
    pub label: Label,
    pub sound: String,
    pub templates: Vec<Template>,
}

pub fn placeholders(mut text: &str) -> Option<Vec<&str>> {
    let mut fields = Vec::new();
    while let Some(pos) = text.find(['{', '}']) {
        let tail = text.get(pos..)?.strip_prefix('{')?;
        let (field, rest) = tail.split_once('}')?;
        if !is_key(field, 64) {
            return None;
        }
        fields.push(field);
        text = rest;
    }
    Some(fields)
}

pub fn valid_sound(sound: &str) -> bool {
    matches!(
        sound,
        "chime_up" | "chime_down" | "bell" | "ding" | "knock" | "pop" | "alert" | "soft"
    )
}

pub(super) fn validate(m: &ManifestV3) -> Result<(), ApiError> {
    let invalid = || invalid("events_invalid", "invalid background event declarations");
    let background = m
        .contributions
        .iter()
        .filter(|c| c.slot == Slot::WorkspaceBackground)
        .count();
    if background != usize::from(!m.events.is_empty())
        || background > 0 && m.profile != Profile::Ui
        || m.events.len() > 4
        || m.kinds.len() > 8
    {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    for sub in &m.events {
        let read = m.read(&sub.read).ok_or_else(invalid)?;
        let mut writes = HashSet::new();
        let mut fields = HashSet::new();
        if !is_key(&sub.id, 32)
            || !ids.insert(&sub.id)
            || sub.on.is_empty()
            || !sub
                .on
                .iter()
                .all(|w| matches!(w.as_str(), "created" | "changed") && writes.insert(w))
            || sub.fields.len() > 8
            || !sub.fields.iter().all(|f| read.fields.contains(f) && fields.insert(f))
        {
            return Err(invalid());
        }
    }
    ids.clear();
    for kind in &m.kinds {
        let read = m
            .events
            .iter()
            .find(|s| s.id == kind.subscription)
            .and_then(|s| m.read(&s.read))
            .ok_or_else(invalid)?;
        let mut templates = HashSet::new();
        if !is_key(&kind.key, 32)
            || !ids.insert(&kind.key)
            || !valid_sound(&kind.sound)
            || !valid_label(&kind.label.en)
            || kind.label.zh.as_ref().is_some_and(|s| !valid_label(s))
            || kind.templates.len() > 3
            || kind.templates.is_empty()
        {
            return Err(invalid());
        }
        for template in &kind.templates {
            if !is_key(&template.id, 32) || !templates.insert(&template.id) {
                return Err(invalid());
            }
            for text in std::iter::once(&template.en).chain(&template.zh) {
                if text.is_empty()
                    || text.chars().count() > 120
                    || !placeholders(text)
                        .is_some_and(|fields| fields.iter().all(|f| read.fields.iter().any(|key| key == f)))
                {
                    return Err(invalid());
                }
            }
        }
    }
    Ok(())
}
