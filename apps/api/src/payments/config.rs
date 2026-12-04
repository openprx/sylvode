//! CRUD and validation for `payment_gateway_configs`.

use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::ApiError;
use crate::extensions::secrets::validate_secret_key;

use super::{ensure_provider_enabled, normalize_provider_key};

/// Stored row of `payment_gateway_configs`.
#[derive(Debug, Clone, Serialize, Deserialize, FromQueryResult)]
pub struct PaymentGatewayConfigRow {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub project_id: Uuid,
    pub installation_id: Option<Uuid>,
    pub provider_key: String,
    pub display_name: String,
    pub supported_currencies: Vec<String>,
    pub supported_regions: Vec<String>,
    pub enabled: bool,
    pub webhook_secret_key: Option<String>,
    pub config: Value,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Request payload to create or update a project's payment gateway configuration.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertPaymentGatewayRequest {
    pub provider_key: String,
    pub display_name: String,
    #[serde(default)]
    pub installation_id: Option<Uuid>,
    #[serde(default)]
    pub supported_currencies: Vec<String>,
    #[serde(default)]
    pub supported_regions: Vec<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub webhook_secret_key: Option<String>,
    #[serde(default = "empty_object")]
    pub config: Value,
}

const fn default_true() -> bool {
    true
}

fn empty_object() -> Value {
    json!({})
}

/// Validates and normalizes ISO-4217 3-letter uppercase currency codes.
pub fn normalize_currencies(currencies: &[String]) -> Result<Vec<String>, ApiError> {
    if currencies.is_empty() {
        return Ok(vec!["USD".to_string()]);
    }
    let mut out = Vec::with_capacity(currencies.len());
    for code in currencies {
        let upper = code.trim().to_ascii_uppercase();
        if upper.len() != 3 || !upper.bytes().all(|b| b.is_ascii_uppercase()) {
            return Err(ApiError::BadRequest(format!("invalid ISO-4217 currency code `{code}`")));
        }
        if !out.contains(&upper) {
            out.push(upper);
        }
    }
    Ok(out)
}

/// Validates and normalizes region codes (lowercase alphanumeric + `_`/`-`).
pub fn normalize_regions(regions: &[String]) -> Result<Vec<String>, ApiError> {
    if regions.is_empty() {
        return Ok(vec!["global".to_string()]);
    }
    let mut out = Vec::with_capacity(regions.len());
    for region in regions {
        let lower = region.trim().to_ascii_lowercase();
        if lower.is_empty()
            || lower.len() > 32
            || !lower
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-')
        {
            return Err(ApiError::BadRequest(format!("invalid region code `{region}`")));
        }
        if !out.contains(&lower) {
            out.push(lower);
        }
    }
    Ok(out)
}

/// Lists all payment gateway configurations for a project within `workspace_id`.
pub async fn list_gateway_configs(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
) -> Result<Vec<PaymentGatewayConfigRow>, ApiError> {
    let rows = PaymentGatewayConfigRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, project_id, installation_id, provider_key, display_name,
                supported_currencies, supported_regions, enabled, webhook_secret_key, config,
                created_at, updated_at
         FROM payment_gateway_configs
         WHERE workspace_id = $1 AND project_id = $2
         ORDER BY provider_key ASC",
        vec![workspace_id.into(), project_id.into()],
    ))
    .all(db)
    .await?;
    Ok(rows)
}

/// Loads all enabled gateway configs matching `(workspace_id, provider_key)` for webhook verification.
pub async fn load_enabled_configs_for_webhook(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    provider_key: &str,
) -> Result<Vec<PaymentGatewayConfigRow>, ApiError> {
    let rows = PaymentGatewayConfigRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, project_id, installation_id, provider_key, display_name,
                supported_currencies, supported_regions, enabled, webhook_secret_key, config,
                created_at, updated_at
         FROM payment_gateway_configs
         WHERE workspace_id = $1 AND provider_key = $2 AND enabled = true
         ORDER BY updated_at DESC",
        vec![workspace_id.into(), provider_key.to_owned().into()],
    ))
    .all(db)
    .await?;
    Ok(rows)
}

/// Creates or updates a project's payment gateway configuration.
pub async fn upsert_gateway_config(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
    req: UpsertPaymentGatewayRequest,
) -> Result<PaymentGatewayConfigRow, ApiError> {
    let provider_key = normalize_provider_key(&req.provider_key)?;
    ensure_provider_enabled(&provider_key)?;
    let display_name = req.display_name.trim().to_owned();
    if display_name.is_empty() || display_name.len() > 120 {
        return Err(ApiError::BadRequest(
            "display_name must be between 1 and 120 characters".to_string(),
        ));
    }
    if !req.config.is_object() {
        return Err(ApiError::BadRequest("config must be a JSON object".to_string()));
    }
    let currencies = normalize_currencies(&req.supported_currencies)?;
    let regions = normalize_regions(&req.supported_regions)?;

    if let Some(ref secret_key) = req.webhook_secret_key {
        validate_secret_key(secret_key)?;
    }

    if let Some(inst_id) = req.installation_id {
        let exists = db
            .query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT 1 FROM installations WHERE id = $1 AND workspace_id = $2",
                vec![inst_id.into(), workspace_id.into()],
            ))
            .await?
            .is_some();
        if !exists {
            return Err(ApiError::not_found("installation not found in workspace"));
        }
    }

    let row = PaymentGatewayConfigRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO payment_gateway_configs
         (workspace_id, project_id, installation_id, provider_key, display_name,
          supported_currencies, supported_regions, enabled, webhook_secret_key, config)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
         ON CONFLICT (project_id, provider_key) DO UPDATE SET
           installation_id = EXCLUDED.installation_id,
           display_name = EXCLUDED.display_name,
           supported_currencies = EXCLUDED.supported_currencies,
           supported_regions = EXCLUDED.supported_regions,
           enabled = EXCLUDED.enabled,
           webhook_secret_key = EXCLUDED.webhook_secret_key,
           config = EXCLUDED.config,
           updated_at = now()
         WHERE payment_gateway_configs.workspace_id = EXCLUDED.workspace_id
         RETURNING id, workspace_id, project_id, installation_id, provider_key, display_name,
                   supported_currencies, supported_regions, enabled, webhook_secret_key, config,
                   created_at, updated_at",
        vec![
            workspace_id.into(),
            project_id.into(),
            req.installation_id.into(),
            provider_key.into(),
            display_name.into(),
            currencies.into(),
            regions.into(),
            req.enabled.into(),
            req.webhook_secret_key.into(),
            req.config.into(),
        ],
    ))
    .one(db)
    .await?
    .ok_or(ApiError::Internal)?;

    Ok(row)
}
