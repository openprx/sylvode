//! Site galleries reference attachments by ID. Storage keys stay on the server.
use axum::{
    Extension,
    extract::{Path, State},
    http::HeaderMap,
    response::Response,
};
use platform::app::AppState;
use sea_orm::{AccessMode, ConnectionTrait, DbBackend, IsolationLevel, Statement, TransactionTrait};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    http::SiteError,
    projection::EffectiveRead,
    records::{self, Binding},
    session::Caller,
    store::SiteRow,
};
use crate::error::ApiError;

#[derive(Default)]
pub(super) struct Galleries {
    fields: Vec<String>,
    images: std::collections::BTreeMap<(Uuid, String), Vec<Value>>,
}

impl Galleries {
    pub(super) fn project(&mut self, record: Uuid, values: &mut Value) {
        if let Some(map) = values.as_object_mut() {
            for key in &self.fields {
                let items = self.images.remove(&(record, key.clone())).unwrap_or_default();
                map.insert(key.clone(), Value::Array(items));
            }
        }
    }
}

/// Load eligible uploaded originals in one query for the page. Download checks the bytes again.
pub(super) async fn galleries(
    db: &impl ConnectionTrait,
    binding: &Binding,
    keys: &[String],
    records: &[Uuid],
) -> Result<Galleries, ApiError> {
    let mut result = Galleries::default();
    let mut ids = Vec::new();
    for f in binding
        .form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if f["type"] == "image"
            && let (Some(key), Some(id)) = (f["key"].as_str(), f["field_id"].as_str())
            && keys.iter().any(|k| k == key)
        {
            result.fields.push(key.to_owned());
            ids.push(id.to_owned());
        }
    }
    if ids.is_empty() || records.is_empty() {
        return Ok(result);
    }
    let rows = db.query_all(Statement::from_sql_and_values(
        DbBackend::Postgres,
        r"SELECT r.id AS record, f.key, image.* FROM unnest($1::uuid[]) r(id)
          CROSS JOIN unnest($2::text[],$3::text[]) f(key,id)
          CROSS JOIN LATERAL (
             SELECT a.id,a.file_name,a.media_metadata,a.created_at FROM form_attachments a
             JOIN upload_objects u ON u.object_key = substring(split_part(a.url,'?',1) FROM '^/(?:api/v1/)?uploads/([^/]+)$')
             WHERE a.form_id=$4 AND a.record_id=r.id AND a.field_key=f.key AND a.field_id=f.id AND a.archived_at IS NULL
               AND u.workspace_id=$5 AND u.project_id=$6 AND u.object_key ~* '[.](png|jpe?g|gif|webp)$'
               AND (u.content_type = CASE lower(substring(u.object_key FROM '[.]([^.]+)$'))
                    WHEN 'jpg' THEN 'image/jpeg' WHEN 'jpeg' THEN 'image/jpeg' WHEN 'gif' THEN 'image/gif'
                    WHEN 'png' THEN 'image/png' WHEN 'webp' THEN 'image/webp' END
                    OR (u.content_type IS NULL AND u.uploader_kind='unknown'))
               AND NOT EXISTS (SELECT FROM upload_objects other WHERE other.thumbnail_key=u.object_key AND other.object_key<>u.object_key)
             ORDER BY a.created_at,a.id LIMIT 12
          ) image ORDER BY r.id,f.key,image.created_at,image.id",
        [records.to_vec().into(),result.fields.clone().into(),ids.into(),binding.form.id.into(),
         binding.form.workspace_id.into(),binding.form.project_id.into()],
    )).await?;
    for row in rows {
        let meta: Value = row.try_get("", "media_metadata")?;
        result
            .images
            .entry((row.try_get("", "record")?, row.try_get("", "key")?))
            .or_default()
            .push(json!({
                "file_id": row.try_get::<Uuid>("", "id")?,
                "name": row.try_get::<String>("", "file_name")?,
                "width": meta.get("source_width").and_then(Value::as_u64),
                "height": meta.get("source_height").and_then(Value::as_u64),
            }));
    }
    Ok(result)
}

fn image_field<'a>(binding: &'a Binding, read: &EffectiveRead, key: &str) -> Option<&'a str> {
    if !read.allows(key) || read.masked.contains(key) {
        return None;
    }
    binding
        .form
        .schema
        .get("fields")?
        .as_array()?
        .iter()
        .find(|f| f["key"] == key && f["type"] == "image")?["field_id"]
        .as_str()
}

/// Read an image through the same binding and row scope as its detail view.
pub async fn download(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_slug, key, id, field, file)): Path<(String, String, Uuid, String, String)>,
) -> Result<Response, SiteError> {
    let file = Uuid::parse_str(&file).map_err(|_| SiteError::not_found())?;
    let caller = Caller::load(&state, site, &headers).await?;
    caller.admit("site.files.read")?;
    let tx = state
        .db
        .begin_with_config(Some(IsolationLevel::RepeatableRead), Some(AccessMode::ReadOnly))
        .await?;
    if let Some(op) = &caller.operator {
        let workspace_role = super::store::workspace_role(&tx, caller.site.workspace_id, op.user_id).await?;
        let site_role = super::store::load_role(&tx, caller.site.id, op.user_id).await?;
        if workspace_role.as_deref() != Some(op.workspace_role.as_str())
            || site_role.is_none_or(|r| r.role != op.role.as_db())
        {
            return Err(SiteError::not_found());
        }
    }
    let binding = Binding::load(&tx, &caller, &key).await?;
    let access = records::read_access(&tx, &caller, &binding)
        .await?
        .ok_or_else(SiteError::not_found)?;
    let field_id = image_field(&binding, &access.read, &field).ok_or_else(SiteError::not_found)?;
    let url = records::attachment_url(&tx, &caller, &binding, &access, id, field_id, file).await?;
    let key = crate::routes::upload::upload_object_key_from_path(url.split('?').next().unwrap_or_default())
        .ok_or_else(SiteError::not_found)?;
    let hide_missing = |err: ApiError| {
        if err.kind() == crate::error::ApiErrorKind::NotFound {
            SiteError::not_found()
        } else {
            err.into()
        }
    };
    let image =
        crate::routes::upload::SiteImage::authorize(&tx, binding.form.workspace_id, binding.form.project_id, key)
            .await
            .map_err(hide_missing)?;
    tx.commit().await?;
    image.response(&state).await.map_err(hide_missing)
}
