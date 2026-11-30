//! Resolve at most fifty watch targets against the current reader's policies.
use std::collections::{BTreeMap, BTreeSet};

use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

use super::handlers::watching::Target;
use crate::{
    error::ApiError,
    forms::{
        permissions::{
            denied_read_fields_from_policy, permission_policy_allows, permission_policy_record_scope,
            role_is_form_admin,
        },
        read_policy::RecordReadPolicy,
        reader_context::{FormNode, MAX_EXPLORED_FORMS, node_restricts, restricted_form_keys},
        relations::relation_target_config,
        schema::{FormField, parse_fields},
    },
};

#[derive(Serialize)]
pub(super) struct Entry {
    #[serde(skip)]
    pub(super) position: i32,
    pub(super) kind: String,
    pub(super) id: Uuid,
    #[serde(flatten)]
    view: View,
}

#[derive(Serialize)]
#[serde(untagged)]
enum View {
    Readable {
        key: String,
        title: String,
        state: String,
        href: String,
        updated: bool,
    },
    Unavailable {
        accessible: bool,
    },
}

impl Entry {
    pub(super) const fn readable(&self) -> bool {
        matches!(self.view, View::Readable { .. })
    }
}

#[derive(FromQueryResult)]
struct Row {
    position: i32,
    id: Uuid,
    kind: String,
    project_id: Option<Uuid>,
    role: String,
    issue_key: Option<String>,
    title: Option<String>,
    issue_state: Option<String>,
    values: Option<Value>,
    archived: bool,
    title_template: Option<String>,
    schema: Option<Value>,
    policy: Option<Value>,
    nodes: Option<Value>,
    updated: bool,
}

fn relations<'a>(schema: &Value, fields: &'a [FormField]) -> impl Iterator<Item = (&'a String, Option<String>)> {
    fields.iter().filter(|f| f.field_type == "relation").map(|f| {
        (
            &f.key,
            relation_target_config(schema, Some(&f.key), None)
                .ok()
                .map(|config| config.form_key),
        )
    })
}

fn restricted_relations(schema: &Value, fields: &[FormField], nodes: Option<&Value>) -> BTreeSet<String> {
    let mut explored = BTreeMap::new();
    for node in nodes.and_then(Value::as_array).into_iter().flatten() {
        if let Some(key) = node["key"].as_str() {
            let schema = &node["schema"];
            let parsed = parse_fields(schema).ok().map(|fields| FormNode {
                restricts: node_restricts(node.get("policy")),
                edges: relations(schema, &fields).map(|(_, edge)| edge).collect(),
            });
            explored.insert(key.to_owned(), parsed);
        }
    }
    let restricted = restricted_form_keys(&explored);
    relations(schema, fields)
        .filter(|(_, edge)| {
            edge.as_ref()
                .is_none_or(|key| !explored.contains_key(key) || restricted.contains(key))
        })
        .map(|(field, _)| field.clone())
        .collect()
}

impl Row {
    fn present(mut self, user: Uuid, workspace: Uuid) -> Entry {
        let kind = std::mem::take(&mut self.kind);
        Entry {
            position: self.position,
            kind,
            id: self.id,
            view: self.view(user, workspace),
        }
    }

    fn view(self, user: Uuid, workspace: Uuid) -> View {
        let hidden = View::Unavailable { accessible: false };
        let (Some(project), Some(title)) = (self.project_id, self.title) else {
            return hidden;
        };
        let base = format!("/workspace/{workspace}/projects/{project}");
        let (key, title, state, href) = if let (Some(key), Some(state)) = (self.issue_key, self.issue_state) {
            (key, title, state, format!("{base}/issues/{}", self.id))
        } else {
            let (Some(schema), Some(template), Some(values)) = (self.schema, self.title_template, self.values) else {
                return hidden;
            };
            let admin = role_is_form_admin(&self.role);
            let acl = self.policy.as_ref().unwrap_or(&Value::Null);
            if !admin
                && (!self.role.trim().eq_ignore_ascii_case("member")
                    || !permission_policy_allows(acl, "form.view")
                    || (permission_policy_record_scope(acl) == "owned"
                        && crate::forms::relation_v2::owner::user(&schema, &values) != Some(user)))
            {
                return hidden;
            }
            let Ok(fields) = parse_fields(&schema) else {
                return hidden;
            };
            let policy = if admin {
                RecordReadPolicy::unrestricted(template)
            } else {
                RecordReadPolicy::new(
                    template,
                    denied_read_fields_from_policy(acl),
                    restricted_relations(&schema, &fields, self.nodes.as_ref()),
                )
            };
            let title = policy.title(self.id, title, &values);
            let key = fields
                .iter()
                .find(|f| f.field_type == "autonumber" && !policy.excluded_fields().contains(&f.key))
                .and_then(|f| values.get(&f.key).and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .map_or_else(|| format!("#{:08x}", self.id.as_fields().0), str::to_owned);
            let state = if self.archived {
                "archived"
            } else {
                fields
                    .iter()
                    .filter(|f| {
                        matches!(f.key.as_str(), "state" | "status")
                            && !matches!(f.field_type.as_str(), "secret" | "relation")
                            && !policy.excluded_fields().contains(&f.key)
                    })
                    .find_map(|f| values.get(&f.key).and_then(Value::as_str))
                    .unwrap_or("active")
            };
            (
                key,
                title,
                state.to_owned(),
                format!("{base}/forms/records/{}", self.id),
            )
        };
        View::Readable {
            key,
            title,
            state,
            href,
            updated: self.updated,
        }
    }
}

pub(super) async fn resolve<C: ConnectionTrait>(
    db: &C,
    user: Uuid,
    workspace: Uuid,
    candidate: Option<&Target>,
) -> Result<Vec<Entry>, ApiError> {
    let rows = Row::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        include_str!("watching.sql"),
        [
            user.into(),
            workspace.into(),
            candidate.map(|t| t.kind.as_str()).into(),
            candidate.map(|t| t.id).into(),
            i64::try_from(MAX_EXPLORED_FORMS)
                .map_err(|_| ApiError::internal())?
                .into(),
        ],
    ))
    .all(db)
    .await?;
    Ok(rows.into_iter().map(|row| row.present(user, workspace)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn watched_record_now_scoped_to_another_owner_has_no_metadata() {
        let id = Uuid::from_u128(1);
        let row = Row {
            position: 0,
            id,
            kind: "record".into(),
            project_id: Some(Uuid::from_u128(2)),
            role: "member".into(),
            issue_key: None,
            title: Some("Private title".into()),
            issue_state: None,
            values: Some(json!({"customer":{"kind":"user","id":Uuid::from_u128(3)}, "status":"private"})),
            archived: false,
            title_template: Some("Private title".into()),
            schema: Some(json!({"fields":[{"key":"customer","type":"owner"}]})),
            policy: Some(json!({"record_scope":"owned"})),
            nodes: None,
            updated: true,
        };
        assert_eq!(
            json!(row.present(Uuid::from_u128(4), Uuid::from_u128(5))),
            json!({"kind":"record","id":id,"accessible":false})
        );
    }
}
