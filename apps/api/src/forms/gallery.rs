//! Gallery identities and display names come from the existing published object catalogue.
use super::types::commerce::GalleryImage;
use crate::{error::ApiError, routes::form::FormResponse};
use sea_orm::{ConnectionTrait, DbBackend, Statement};
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;

async fn resolve(db: &impl ConnectionTrait, form: &FormResponse, value: &Value) -> Result<Option<Value>, ApiError> {
    let Some(items) = value.as_array().filter(|a| a.len() <= 12) else {
        return Ok(None);
    };
    let Ok(mut images) = items
        .iter()
        .map(GalleryImage::deserialize)
        .collect::<Result<Vec<_>, _>>()
    else {
        return Ok(None);
    };
    if images.is_empty() {
        return Ok(Some(Value::Array(Vec::new())));
    }
    let keys = images
        .iter()
        .flat_map(|i| ["png", "jpg", "jpeg", "webp", "gif"].map(|ext| format!("{}.{ext}", i.file_id)))
        .collect::<Vec<_>>();
    let mut names = BTreeMap::new();
    for row in db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT split_part(object_key,'.',1) AS id, coalesce(original_name,object_key) AS name FROM upload_objects
        WHERE workspace_id=$1 AND project_id=$2 AND object_key=ANY($3)
        AND content_type IN ('image/png','image/jpeg','image/webp','image/gif')",
            [form.workspace_id.into(), form.project_id.into(), keys.into()],
        ))
        .await?
    {
        let id: String = row.try_get("", "id")?;
        if names.insert(id, row.try_get::<String>("", "name")?).is_some() {
            return Ok(None);
        }
    }
    for image in &mut images {
        let Some(name) = names.get(&image.file_id.to_string()) else {
            return Ok(None);
        };
        if image.width == 0 || image.height == 0 {
            return Ok(None);
        }
        image.name.clone_from(name);
    }
    Ok(Some(serde_json::to_value(images).map_err(|_| ApiError::Internal)?))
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
        .filter(|f| f["type"] == "image" && f["multiple"] == true)
    {
        if let Some(value) = f["key"].as_str().and_then(|k| values.get_mut(k))
            && !value.is_null()
        {
            *value = resolve(db, form, value)
                .await?
                .ok_or_else(|| ApiError::bad_request_coded("image_unavailable", "gallery image is unavailable"))?;
        }
    }
    Ok(())
}

pub async fn site_values(
    db: &impl ConnectionTrait,
    form: &FormResponse,
    fields: &[crate::site::projection::SiteField],
    keys: &[String],
    values: &mut Value,
) -> Result<(), ApiError> {
    // Lookup fields use their resolved source type here as well.
    for field in fields
        .iter()
        .filter(|f| f.field_type == "image" && keys.contains(&f.key))
    {
        if let Some(value) = values.get_mut(&field.key) {
            *value = resolve(db, form, value)
                .await?
                .unwrap_or_else(|| Value::Array(Vec::new()));
        }
    }
    Ok(())
}
