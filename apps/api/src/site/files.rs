//! Site file IDs are scoped to a readable image field on a visible record.
use std::collections::BTreeMap;

use axum::{
    Extension,
    extract::{Path, State},
    http::{HeaderMap, HeaderValue, header},
    response::Response,
};
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde::Serialize;
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    http::SiteError,
    records::{self, Binding},
    session::Caller,
    store::SiteRow,
};
use crate::{error::ApiError, routes::form::FormResponse};

#[derive(Serialize)]
struct ImageFile {
    #[serde(skip)]
    key: String,
    file_id: Uuid,
    name: String,
    width: Option<u64>,
    height: Option<u64>,
}

#[derive(Default)]
pub(super) struct Galleries {
    single: Vec<String>,
    multiple: Vec<String>,
    images: BTreeMap<(Uuid, String), Vec<ImageFile>>,
}

impl Galleries {
    /// Pre-resolves all `multiple` gallery fields across a page of records in one SQL query,
    /// eliminating per-record N+1 lookups into `upload_objects`.
    pub(super) async fn preload_multiple(
        &mut self,
        db: &impl ConnectionTrait,
        form: &FormResponse,
        rows: &[(Uuid, &Value)],
    ) -> Result<(), ApiError> {
        if self.multiple.is_empty() || rows.is_empty() {
            return Ok(());
        }
        let mut refs: Vec<(Uuid, String, &Value)> = Vec::with_capacity(rows.len() * self.multiple.len());
        for (record_id, values) in rows {
            for key in &self.multiple {
                refs.push((*record_id, key.clone(), values.get(key).unwrap_or(&Value::Null)));
            }
        }
        let raw_values: Vec<&Value> = refs.iter().map(|(_, _, v)| *v).collect();
        let resolved = crate::forms::gallery::resolve_batch(db, form, &raw_values).await?;
        for ((record_id, field_key, _), maybe_images) in refs.into_iter().zip(resolved) {
            let files: Vec<ImageFile> = maybe_images
                .unwrap_or_default()
                .into_iter()
                .map(|(image, key)| ImageFile {
                    key,
                    file_id: image.file_id,
                    name: image.name,
                    width: Some(u64::from(image.width)),
                    height: Some(u64::from(image.height)),
                })
                .collect();
            self.images.insert((record_id, field_key), files);
        }
        Ok(())
    }

    pub(super) async fn project(
        &mut self,
        db: &impl ConnectionTrait,
        form: &FormResponse,
        record: Uuid,
        values: &mut Value,
    ) -> Result<(), ApiError> {
        for key in &self.single {
            let files = self.images.remove(&(record, key.clone())).unwrap_or_default();
            values[key] = json!(files);
        }
        for key in &self.multiple {
            if let Some(files) = self.images.remove(&(record, key.clone())) {
                values[key] = json!(files);
            } else {
                values[key] = json!(measured_files(db, form, &values[key]).await?);
            }
        }
        Ok(())
    }
}

async fn measured_files(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    value: &Value,
) -> Result<Vec<ImageFile>, ApiError> {
    let images = crate::forms::gallery::resolve(db, form, value)
        .await?
        .unwrap_or_default();
    Ok(images
        .into_iter()
        .map(|(image, key)| ImageFile {
            key,
            file_id: image.file_id,
            name: image.name,
            width: Some(u64::from(image.width)),
            height: Some(u64::from(image.height)),
        })
        .collect())
}

/// Load eligible uploaded originals in one query for the page. Download checks the bytes again.
pub(super) async fn galleries(
    db: &impl ConnectionTrait,
    binding: &Binding,
    keys: &[String],
    records: &[Uuid],
    requested: Option<Uuid>,
) -> Result<Galleries, ApiError> {
    let mut result = Galleries::default();
    let mut ids = Vec::new();
    let fields = crate::forms::schema::parse_fields(&binding.form.schema).map_err(|_| ApiError::Internal)?;
    for field in fields {
        if field.field_type == "image" && keys.contains(&field.key) {
            if field.multiple_images {
                result.multiple.push(field.key);
            } else {
                result.single.push(field.key);
                ids.push(field.field_id);
            }
        }
    }
    if ids.is_empty() || records.is_empty() {
        return Ok(result);
    }
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            include_str!("single_image_files.sql"),
            [
                records.to_vec().into(),
                result.single.clone().into(),
                ids.into(),
                binding.form.id.into(),
                binding.form.workspace_id.into(),
                binding.form.project_id.into(),
                requested.into(),
            ],
        ))
        .await?;
    for row in rows {
        let key: String = row.try_get("", "object_key")?;
        result
            .images
            .entry((row.try_get("", "record")?, row.try_get("", "key")?))
            .or_default()
            .push(ImageFile {
                file_id: row.try_get("", "file_id")?,
                name: row.try_get("", "name")?,
                width: row.try_get::<Option<Value>>("", "width")?.and_then(|v| v.as_u64()),
                height: row.try_get::<Option<Value>>("", "height")?.and_then(|v| v.as_u64()),
                key,
            });
    }
    Ok(result)
}

/// Read an image through the same binding and row scope as its detail view.
pub async fn download(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    headers: HeaderMap,
    Path((_slug, key, id, field, file)): Path<(String, String, Uuid, String, String)>,
) -> Result<Response, SiteError> {
    let file = Uuid::parse_str(&file).map_err(|_| SiteError::not_found())?;
    let public_cache_key = format!("site_file:pub:{}:{key}:{id}:{field}:{file}", site.id);
    if let Some(cached_object_key) = state.cache().get_json::<String>(&public_cache_key).await {
        if let Ok(mut response) = crate::routes::upload::SiteImage::serve_verified_cached(&cached_object_key).await {
            response
                .headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=300"));
            return Ok(response);
        }
        state.cache().invalidate_key(&public_cache_key).await;
    }
    let (caller, tx) = Caller::read_snapshot(&state, site, &headers, "site.files.read").await?;
    let binding = Binding::load(&tx, &caller, &key).await?;
    let access = records::read_access(&tx, &caller, &binding)
        .await?
        .ok_or_else(SiteError::not_found)?;
    let is_public = access.is_public();
    if !access.read.allows(&field) || access.read.masked.contains(&field) {
        return Err(SiteError::not_found());
    }
    let values = records::image_values(&tx, &caller, &binding, &access, id).await?;
    let mut fields = galleries(&tx, &binding, std::slice::from_ref(&field), &[id], Some(file)).await?;
    let files = if fields.multiple.contains(&field) {
        measured_files(&tx, &binding.form, values.get(&field).unwrap_or(&Value::Null)).await?
    } else {
        fields.images.remove(&(id, field)).unwrap_or_default()
    };
    let key = files
        .into_iter()
        .find(|image| image.file_id == file)
        .ok_or_else(SiteError::not_found)?
        .key;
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
    let authorized_key = image.object_key().to_owned();
    tx.commit().await?;
    let mut response = image.response(&state).await.map_err(hide_missing)?;
    if is_public {
        state
            .cache()
            .set_json(&public_cache_key, &authorized_key, std::time::Duration::from_mins(1))
            .await;
    }
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("private, max-age=300"));
    Ok(response)
}
