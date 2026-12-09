//! Gallery identities, names and dimensions come from the existing published object catalogue.
use super::types::commerce::GalleryImage;
use crate::{error::ApiError, routes::form::FormResponse};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

pub async fn resolve(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    value: &Value,
) -> Result<Option<Vec<(GalleryImage, String)>>, ApiError> {
    let Some(items) = value.as_array().filter(|a| a.len() <= 12) else {
        return Ok(None);
    };
    let Ok(images) = items
        .iter()
        .map(GalleryImage::deserialize)
        .collect::<Result<Vec<_>, _>>()
    else {
        return Ok(None);
    };
    if images.is_empty() {
        return Ok(Some(Vec::new()));
    }
    let keys = images
        .iter()
        .flat_map(|i| ["png", "jpg", "jpeg", "webp", "gif"].map(|ext| format!("{}.{ext}", i.file_id)))
        .collect::<Vec<_>>();
    let mut metadata = BTreeMap::new();
    for row in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT object_key, split_part(object_key,'.',1) AS id, coalesce(original_name,object_key) AS name, image_width, image_height FROM upload_objects
        WHERE workspace_id=$1 AND project_id=$2 AND object_key=ANY($3)
        AND image_width IS NOT NULL AND image_height IS NOT NULL
        AND content_type IN ('image/png','image/jpeg','image/webp','image/gif')",
            [form.workspace_id.into(), form.project_id.into(), keys.into()],
        ))
        .await?
    {
        let id: String = row.try_get("", "id")?;
        let name: String = row.try_get("", "name")?;
        let width = u32::try_from(row.try_get::<i64>("", "image_width")?).map_err(|_| ApiError::Internal)?;
        let height = u32::try_from(row.try_get::<i64>("", "image_height")?).map_err(|_| ApiError::Internal)?;
        let key: String = row.try_get("", "object_key")?;
        if metadata.insert(id, (name, width, height, key)).is_some() {
            return Ok(None);
        }
    }
    Ok(images
        .into_iter()
        .map(|mut image| {
            let (name, width, height, key) = metadata.get(&image.file_id.to_string())?;
            image.width = *width;
            image.height = *height;
            image.name.clone_from(name);
            Some((image, key.clone()))
        })
        .collect())
}

/// Batch variant of [`resolve`]: loads `upload_objects` metadata for every gallery field across
/// an entire page of records in a single SQL query instead of one query per record.
pub async fn resolve_batch(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    values: &[&Value],
) -> Result<Vec<Option<Vec<(GalleryImage, String)>>>, ApiError> {
    let parsed: Vec<Option<Vec<GalleryImage>>> = values
        .iter()
        .map(|value| {
            let items = value.as_array().filter(|a| a.len() <= 12)?;
            items
                .iter()
                .map(GalleryImage::deserialize)
                .collect::<Result<Vec<_>, _>>()
                .ok()
        })
        .collect();

    let mut keys = Vec::new();
    for images in parsed.iter().flatten() {
        for image in images {
            for ext in ["png", "jpg", "jpeg", "webp", "gif"] {
                keys.push(format!("{}.{ext}", image.file_id));
            }
        }
    }
    keys.sort();
    keys.dedup();

    let mut metadata: BTreeMap<String, Option<(String, u32, u32, String)>> = BTreeMap::new();
    if !keys.is_empty() {
        for row in db
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT object_key, split_part(object_key,'.',1) AS id, coalesce(original_name,object_key) AS name, image_width, image_height FROM upload_objects
            WHERE workspace_id=$1 AND project_id=$2 AND object_key=ANY($3)
            AND image_width IS NOT NULL AND image_height IS NOT NULL
            AND content_type IN ('image/png','image/jpeg','image/webp','image/gif')",
                [form.workspace_id.into(), form.project_id.into(), keys.into()],
            ))
            .await?
        {
            let id: String = row.try_get("", "id")?;
            let name: String = row.try_get("", "name")?;
            let width = u32::try_from(row.try_get::<i64>("", "image_width")?).map_err(|_| ApiError::Internal)?;
            let height = u32::try_from(row.try_get::<i64>("", "image_height")?).map_err(|_| ApiError::Internal)?;
            let key: String = row.try_get("", "object_key")?;
            match metadata.entry(id) {
                std::collections::btree_map::Entry::Occupied(mut e) => {
                    // Ambiguous duplicate extensions for the same file_id fail closed like `resolve`.
                    e.insert(None);
                }
                std::collections::btree_map::Entry::Vacant(e) => {
                    e.insert(Some((name, width, height, key)));
                }
            }
        }
    }

    Ok(parsed
        .into_iter()
        .map(|maybe_images| {
            let images = maybe_images?;
            images
                .into_iter()
                .map(|mut image| {
                    let (name, width, height, key) = metadata.get(&image.file_id.to_string())?.as_ref()?;
                    image.width = *width;
                    image.height = *height;
                    image.name.clone_from(name);
                    Some((image, key.clone()))
                })
                .collect()
        })
        .collect())
}

pub(super) async fn validate(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    values: &mut Value,
) -> Result<(), ApiError> {
    for f in form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|f| f.get("type").and_then(Value::as_str).map(str::trim) == Some("image") && f["multiple"] == true)
    {
        if let Some(value) = f["key"].as_str().and_then(|k| values.get_mut(k))
            && !value.is_null()
        {
            let images = resolve(db, form, value)
                .await?
                .ok_or_else(|| ApiError::bad_request_coded("image_unavailable", "gallery image is unavailable"))?;
            *value = serde_json::to_value(images.into_iter().map(|(image, _)| image).collect::<Vec<_>>())
                .map_err(|_| ApiError::Internal)?;
        }
    }
    Ok(())
}
