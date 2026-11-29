//! Whole-list rule replacement, serialized with binding changes and form budgets.
use super::super::{admin, check_admin, insert_binding_receipt, stored_manifest_v3};
use super::{refusal, statement};
use crate::{
    error::ApiError,
    plugins::package_v3::{ManifestV3, events::valid_sound},
    response::ApiResponse,
};
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{ConnectionTrait, DatabaseTransaction, FromQueryResult};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Save {
    expected_generation: i64,
    request_id: Uuid,
    rules: Vec<Rule>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    subscription: String,
    write: String,
    field: Option<String>,
    field_id: Option<String>,
    from: Option<Vec<Value>>,
    to: Option<Vec<Value>>,
    kind: String,
    sound: String,
    #[serde(default)]
    notify_actor: bool,
    enabled: bool,
}
fn invalid() -> ApiError {
    ApiError::invalid_update("invalid event rule for the current binding and form schema")
}
async fn list<C: ConnectionTrait>(db: &C, project: Uuid, key: &str) -> Result<Value, ApiError> {
    let row = db.query_one(statement(
        "SELECT b.generation,coalesce((SELECT jsonb_agg(jsonb_build_object('id',r.id,'subscription',r.subscription,
     'write',r.write,'field',r.field,'field_id',r.field_id,'from',r.from_values,'to',r.to_values,'kind',r.kind,
     'sound',r.sound,'notify_actor',r.notify_actor,'enabled',r.enabled,'stale',NOT sv_pe_field_current(r,f.schema) OR f.archived_at IS NOT NULL)
     ORDER BY r.position) FROM form_plugin_event_rules r JOIN project_forms f ON f.id=r.form_id
     WHERE r.key=b.key AND r.project_id=b.project_id),'[]') AS rules FROM form_plugin_bindings b WHERE b.project_id=$1 AND b.key=$2",
        vec![project.into(), key.into()],
    )).await?.ok_or_else(|| ApiError::not_found("binding not found"))?;
    Ok(json!({"generation":row.try_get::<i64>("","generation")?,"rules":row.try_get::<Value>("","rules")?}))
}
pub async fn get(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((project, key)): Path<(Uuid, String)>,
) -> Result<Response, ApiError> {
    super::super::require_extensions()?;
    admin(&state, &claims, project).await?;
    Ok(ApiResponse::success(list(&state.db, project, &key).await?).into_response())
}
#[derive(FromQueryResult)]
struct Form {
    id: Uuid,
    key: String,
    schema: Value,
    active: bool,
}

impl Rule {
    fn form_key<'a>(&self, m: &'a ManifestV3, grants: &[String]) -> Result<&'a str, ApiError> {
        let sub = m
            .events
            .iter()
            .find(|s| s.id == self.subscription)
            .ok_or_else(invalid)?;
        let read = m.read(&sub.read).ok_or_else(invalid)?;
        if !sub.on.contains(&self.write)
            || !valid_sound(&self.sound)
            || !m.kinds.iter().any(|k| k.key == self.kind && k.subscription == sub.id)
            || ![
                "ui.display".to_string(),
                format!("events:{}", sub.id),
                format!("read:{}", read.id),
            ]
            .iter()
            .all(|g| grants.contains(g))
            || self
                .field
                .as_ref()
                .is_some_and(|f| !sub.fields.contains(f) || !read.fields.contains(f))
            || (self.field.is_none() && (self.write != "created" || self.from.is_some() || self.to.is_some()))
        {
            return Err(invalid());
        }
        Ok(&read.form_key)
    }
    async fn insert(
        &self,
        tx: &DatabaseTransaction,
        project: Uuid,
        key: &str,
        generation: i64,
        form: &Form,
        position: i16,
    ) -> Result<(), ApiError> {
        let (field_id, field_type, options) = if let Some(key) = &self.field {
            let field = form
                .schema
                .get("fields")
                .and_then(Value::as_array)
                .and_then(|fields| {
                    fields
                        .iter()
                        .find(|f| f.get("key").and_then(Value::as_str) == Some(key))
                })
                .ok_or_else(invalid)?;
            let ty = field.get("type").and_then(Value::as_str).ok_or_else(invalid)?;
            let choices = field.get("options").cloned().unwrap_or_else(|| json!([]));
            if !matches!(ty, "single_select" | "boolean")
                || !self.from.iter().chain(&self.to).flatten().all(|v| match ty {
                    "boolean" => v.is_boolean(),
                    _ => v
                        .as_str()
                        .is_some_and(|s| s.len() <= 64 && choices.as_array().is_some_and(|opts| opts.contains(v))),
                })
            {
                return Err(invalid());
            }
            let field_id = field
                .get("field_id")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?
                .to_owned();
            (Some(field_id), Some(ty.to_owned()), Some(choices))
        } else {
            (None, None, None)
        };
        tx.execute(statement(
            "INSERT INTO form_plugin_event_rules(project_id,key,binding_generation,form_id,subscription,write,
            field,field_id,field_type,field_options,from_values,to_values,kind,sound,notify_actor,enabled,position)
            VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16,$17)",
            vec![
                project.into(),
                key.into(),
                generation.into(),
                form.id.into(),
                self.subscription.clone().into(),
                self.write.clone().into(),
                self.field.clone().into(),
                field_id.into(),
                field_type.into(),
                options.into(),
                self.from.as_ref().map(|v| json!(v)).into(),
                self.to.as_ref().map(|v| json!(v)).into(),
                self.kind.clone().into(),
                self.sound.clone().into(),
                self.notify_actor.into(),
                self.enabled.into(),
                position.into(),
            ],
        ))
        .await?;
        Ok(())
    }
}
pub async fn put(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Path((project, key)): Path<(Uuid, String)>,
    Json(raw): Json<Value>,
) -> Result<Response, ApiError> {
    super::super::require_extensions()?;
    let req: Save = serde_json::from_value(raw.clone()).map_err(|_| invalid())?;
    let (ws, actor) = admin(&state, &claims, project).await?;
    let locks = crate::locks::begin(&state.db, ws, crate::locks::WsMode::Fence)
        .await?
        .actor(actor, &claims)
        .await?
        .projects(&[project], crate::locks::ProjMode::Update)
        .await?
        .binding(project, &key)
        .await?;
    let tx = locks.tx();
    check_admin(tx, ws, actor).await?;
    if let Some(receipt) = tx
        .query_one(statement(
            "SELECT actor_id,request,response FROM form_plugin_binding_changes
        WHERE project_id=$1 AND key=$2 AND request_id=$3",
            vec![project.into(), key.clone().into(), req.request_id.into()],
        ))
        .await?
    {
        if receipt.try_get::<Uuid>("", "actor_id")? != actor || receipt.try_get::<Value>("", "request")? != raw {
            return Ok(refusal(StatusCode::CONFLICT, "request_id_reused"));
        }
        return Ok(ApiResponse::success(receipt.try_get::<Value>("", "response")?).into_response());
    }
    let binding = tx
        .query_one(statement(
            "SELECT b.generation,b.grants,p.manifest FROM form_plugin_bindings b
         JOIN form_plugin_packages p ON p.id=b.package_id
         WHERE b.project_id=$1 AND b.key=$2 AND p.library_revoked_at IS NULL",
            vec![project.into(), key.clone().into()],
        ))
        .await?;
    let Some(binding) = binding else {
        return Ok(refusal(StatusCode::CONFLICT, "stale_binding"));
    };
    let generation = binding.try_get::<i64>("", "generation")?;
    if generation != req.expected_generation {
        return Ok(refusal(StatusCode::CONFLICT, "stale_binding"));
    }
    let manifest = stored_manifest_v3(&binding.try_get("", "manifest")?)?;
    let grants = binding.try_get::<Vec<String>>("", "grants")?;
    if req.rules.len() > 32 {
        return Ok(refusal(StatusCode::CONFLICT, "rule_budget_exceeded"));
    }
    let keys = req
        .rules
        .iter()
        .map(|r| r.form_key(&manifest, &grants).map(str::to_owned))
        .collect::<Result<Vec<_>, _>>()?;
    let ids = tx.query_all(statement(
        "SELECT f.id FROM project_forms f WHERE f.project_id=$1 AND
        ((f.key=ANY($3) AND f.archived_at IS NULL) OR EXISTS(SELECT FROM form_plugin_event_rules r WHERE r.project_id=$1 AND r.key=$2 AND r.form_id=f.id))
        ORDER BY f.id",
        vec![project.into(), key.clone().into(), keys.clone().into()],
    )).await?.iter().map(|row| row.try_get("", "id")).collect::<Result<Vec<Uuid>, _>>()?;
    let locks = locks.forms(&ids, false, true).await?;
    let tx = locks.tx();
    let forms = Form::find_by_statement(statement(
        "SELECT id,key,schema,archived_at IS NULL AS active FROM project_forms WHERE project_id=$1 AND id=ANY($2)",
        vec![project.into(), ids.clone().into()],
    ))
    .all(tx)
    .await?;
    tx.execute(statement(
        "DELETE FROM form_plugin_event_rules WHERE project_id=$1 AND key=$2",
        vec![project.into(), key.clone().into()],
    ))
    .await?;
    let next = generation.checked_add(1).ok_or_else(ApiError::internal)?;
    for (i, (rule, form_key)) in req.rules.iter().zip(&keys).enumerate() {
        let form = forms
            .iter()
            .find(|f| f.active && &f.key == form_key)
            .ok_or_else(invalid)?;
        rule.insert(tx, project, &key, next, form, i16::try_from(i).map_err(|_| invalid())?)
            .await?;
    }
    let over_budget = tx
        .query_one(statement(
            "SELECT form_id FROM form_plugin_event_rules WHERE enabled AND form_id=ANY($1)
         GROUP BY form_id HAVING count(*)>64 LIMIT 1",
            vec![ids.into()],
        ))
        .await?;
    if over_budget.is_some() {
        return Ok(refusal(StatusCode::CONFLICT, "rule_budget_exceeded"));
    }
    tx.execute(statement(
        "UPDATE form_plugin_bindings SET generation=$3 WHERE project_id=$1 AND key=$2",
        vec![project.into(), key.clone().into(), next.into()],
    ))
    .await?;
    let result = list(tx, project, &key).await?;
    insert_binding_receipt(tx, project, &key, req.request_id, actor, raw, &result).await?;
    locks.commit().await?;
    Ok(ApiResponse::success(result).into_response())
}
