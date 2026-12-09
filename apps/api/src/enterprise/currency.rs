//! Multi-currency engine: authoritative ISO-4217 minor-unit precision table, exact
//! `rust_decimal` FX conversion, cross-currency aggregation guard, and workspace exchange-rate
//! snapshot CRUD endpoints.

use std::collections::HashMap;
use std::str::FromStr;

use axum::{
    Extension, Json,
    extract::{Path, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims, timestamp::Timestamp};
use rust_decimal::{Decimal, RoundingStrategy};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::{
    error::ApiError,
    locks::{self, WriterScope, WsMode},
    middleware::bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
    response::ApiResponse,
};

/// Sorted authoritative ISO-4217 `(currency_code, minor_unit_decimals)` table.
const ISO_4217_PRECISION: &[(&str, u32)] = &[
    ("AED", 2),
    ("ARS", 2),
    ("AUD", 2),
    ("BDT", 2),
    ("BGN", 2),
    ("BHD", 3),
    ("BIF", 0),
    ("BRL", 2),
    ("CAD", 2),
    ("CHF", 2),
    ("CLP", 0),
    ("CNY", 2),
    ("COP", 2),
    ("CZK", 2),
    ("DJF", 0),
    ("DKK", 2),
    ("EGP", 2),
    ("EUR", 2),
    ("GBP", 2),
    ("GNF", 0),
    ("HKD", 2),
    ("HUF", 2),
    ("IDR", 2),
    ("ILS", 2),
    ("INR", 2),
    ("IQD", 3),
    ("ISK", 0),
    ("JOD", 3),
    ("JPY", 0),
    ("KES", 2),
    ("KMF", 0),
    ("KRW", 0),
    ("KWD", 3),
    ("LKR", 2),
    ("LYD", 3),
    ("MAD", 2),
    ("MXN", 2),
    ("MYR", 2),
    ("NGN", 2),
    ("NOK", 2),
    ("NZD", 2),
    ("OMR", 3),
    ("PEN", 2),
    ("PHP", 2),
    ("PKR", 2),
    ("PLN", 2),
    ("PYG", 0),
    ("QAR", 2),
    ("RON", 2),
    ("RUB", 2),
    ("RWF", 0),
    ("SAR", 2),
    ("SEK", 2),
    ("SGD", 2),
    ("THB", 2),
    ("TND", 3),
    ("TRY", 2),
    ("TWD", 2),
    ("UAH", 2),
    ("UGX", 0),
    ("USD", 2),
    ("VND", 0),
    ("VUV", 0),
    ("XAF", 0),
    ("XOF", 0),
    ("XPF", 0),
    ("ZAR", 2),
];

/// Normalizes and validates an ISO-4217 currency code against the authoritative precision table.
pub fn normalize_currency_code(raw: &str) -> Result<String, ApiError> {
    let code = raw.trim().to_ascii_uppercase();
    if code.len() != 3 || !code.bytes().all(|b| b.is_ascii_uppercase()) {
        return Err(ApiError::BadRequest(format!("invalid ISO-4217 currency code: `{raw}`")));
    }
    if ISO_4217_PRECISION
        .binary_search_by_key(&code.as_str(), |(k, _)| *k)
        .is_err()
    {
        return Err(ApiError::BadRequest(format!(
            "unsupported ISO-4217 currency code: `{code}`"
        )));
    }
    Ok(code)
}

/// Returns the authoritative ISO-4217 minor-unit decimal precision (`0`, `2`, or `3`) for `currency`.
pub fn minor_unit_precision(currency: &str) -> Result<u32, ApiError> {
    let code = normalize_currency_code(currency)?;
    let idx = ISO_4217_PRECISION
        .binary_search_by_key(&code.as_str(), |(k, _)| *k)
        .map_err(|_| ApiError::BadRequest(format!("unsupported ISO-4217 currency code: `{code}`")))?;
    ISO_4217_PRECISION
        .get(idx)
        .map(|(_, precision)| *precision)
        .ok_or(ApiError::Internal)
}

/// Rounds an exact decimal amount to the ISO-4217 minor-unit precision of `currency`.
pub fn quantize_currency(amount: Decimal, currency: &str) -> Result<Decimal, ApiError> {
    let scale = minor_unit_precision(currency)?;
    Ok(amount.round_dp_with_strategy(scale, RoundingStrategy::MidpointAwayFromZero))
}

/// Looks up the exact FX multiplier converting 1 unit of `from_currency` into `to_currency`.
///
/// Checks direct `(from, to)` first, then falls back to `1 / rate(to, from)` if a positive inverse
/// snapshot is stored. Returns an error whenever no FX snapshot exists.
pub fn resolve_fx_rate<S: std::hash::BuildHasher>(
    from_currency: &str,
    to_currency: &str,
    rates: &HashMap<(String, String), Decimal, S>,
) -> Result<Decimal, ApiError> {
    let from = normalize_currency_code(from_currency)?;
    let to = normalize_currency_code(to_currency)?;
    if from == to {
        return Ok(Decimal::ONE);
    }
    if let Some(&direct) = rates.get(&(from.clone(), to.clone())) {
        if direct <= Decimal::ZERO {
            return Err(ApiError::BadRequest(format!(
                "invalid non-positive FX rate for {from}->{to}"
            )));
        }
        return Ok(direct);
    }
    if let Some(&inverse) = rates.get(&(to.clone(), from.clone())) {
        if inverse <= Decimal::ZERO {
            return Err(ApiError::BadRequest(format!(
                "invalid non-positive FX rate for {to}->{from}"
            )));
        }
        return Decimal::ONE
            .checked_div(inverse)
            .ok_or_else(|| ApiError::BadRequest(format!("FX rate division overflow for {from}->{to}")));
    }
    Err(ApiError::BadRequest(format!(
        "missing exchange rate snapshot for {from} -> {to}; raw cross-currency aggregation is refused"
    )))
}

/// Converts `amount` from `from_currency` into `to_currency` using exact `rust_decimal` arithmetic
/// and rounds to `to_currency`'s ISO-4217 minor-unit precision.
pub fn convert_amount<S: std::hash::BuildHasher>(
    amount: Decimal,
    from_currency: &str,
    to_currency: &str,
    rates: &HashMap<(String, String), Decimal, S>,
) -> Result<Decimal, ApiError> {
    let rate = resolve_fx_rate(from_currency, to_currency, rates)?;
    let converted = amount
        .checked_mul(rate)
        .ok_or_else(|| ApiError::BadRequest("currency conversion arithmetic overflow".to_string()))?;
    quantize_currency(converted, to_currency)
}

/// Cross-currency aggregation guard into `base` currency.
///
/// Converts every `(amount, currency)` into `base` using exact `rust_decimal` FX snapshots and
/// refuses raw cross-currency addition whenever any required FX rate snapshot is missing.
pub fn aggregate_in_base_currency<S: std::hash::BuildHasher>(
    items: &[(Decimal, &str)],
    base: &str,
    rates: &HashMap<(String, String), Decimal, S>,
) -> Result<Decimal, ApiError> {
    let base_code = normalize_currency_code(base)?;
    let mut total = Decimal::ZERO;
    for &(amount, item_currency) in items {
        let rate = resolve_fx_rate(item_currency, &base_code, rates)?;
        let converted = amount
            .checked_mul(rate)
            .ok_or_else(|| ApiError::BadRequest("currency aggregation arithmetic overflow".to_string()))?;
        total = total
            .checked_add(converted)
            .ok_or_else(|| ApiError::BadRequest("currency aggregation sum overflow".to_string()))?;
    }
    quantize_currency(total, &base_code)
}

/// Loads all stored FX rate snapshots for `workspace_id` into a lookup map keyed by
/// `(base_currency, quote_currency)`.
pub async fn load_workspace_fx_rates(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
) -> Result<HashMap<(String, String), Decimal>, ApiError> {
    #[derive(FromQueryResult)]
    struct FxPairRow {
        base_currency: String,
        quote_currency: String,
        rate_text: String,
    }

    let rows = FxPairRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT base_currency, quote_currency, rate::text AS rate_text \
         FROM workspace_exchange_rates WHERE workspace_id = $1",
        vec![workspace_id.into()],
    ))
    .all(db)
    .await?;

    let mut map = HashMap::with_capacity(rows.len());
    for row in rows {
        let rate = Decimal::from_str(&row.rate_text).map_err(|_| ApiError::Internal)?;
        map.insert((row.base_currency, row.quote_currency), rate);
    }
    Ok(map)
}

// ---------------------------------------------------------------------------
// HTTP Handlers
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
pub struct ExchangeRateResponse {
    pub id: Uuid,
    pub workspace_id: Uuid,
    pub base_currency: String,
    pub quote_currency: String,
    pub rate: String,
    pub effective_at: String,
    pub updated_by: Option<Uuid>,
}

#[derive(Debug, FromQueryResult)]
struct ExchangeRateRow {
    id: Uuid,
    workspace_id: Uuid,
    base_currency: String,
    quote_currency: String,
    rate_text: String,
    effective_at: Timestamp,
    updated_by: Option<Uuid>,
}

impl ExchangeRateRow {
    fn into_response(self) -> ExchangeRateResponse {
        ExchangeRateResponse {
            id: self.id,
            workspace_id: self.workspace_id,
            base_currency: self.base_currency,
            quote_currency: self.quote_currency,
            rate: self.rate_text,
            effective_at: self.effective_at.to_rfc3339(),
            updated_by: self.updated_by,
        }
    }
}

/// Deserializes an exact `Decimal` from either a JSON string (`"154.25"`) or a JSON number (`154.25`).
fn deserialize_decimal_flexible<'de, D>(deserializer: D) -> Result<Decimal, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum StringOrNumber {
        Str(String),
        Num(serde_json::Number),
    }

    let raw = StringOrNumber::deserialize(deserializer)?;
    let text = match raw {
        StringOrNumber::Str(s) => s,
        StringOrNumber::Num(n) => n.to_string(),
    };
    Decimal::from_str(text.trim()).map_err(serde::de::Error::custom)
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpsertExchangeRateRequest {
    pub base_currency: String,
    pub quote_currency: String,
    #[serde(deserialize_with = "deserialize_decimal_flexible")]
    pub rate: Decimal,
    pub effective_at: Option<String>,
}

fn validate_fx_rate_bounds(rate: Decimal) -> Result<Decimal, ApiError> {
    if rate <= Decimal::ZERO {
        return Err(ApiError::BadRequest("exchange rate must be greater than 0".to_string()));
    }
    let normalized = rate.normalize();
    if normalized.scale() > 8 {
        return Err(ApiError::BadRequest(
            "exchange rate supports at most 8 decimal places".to_string(),
        ));
    }
    let max_rate = Decimal::from_str("999999999999.99999999").map_err(|_| ApiError::Internal)?;
    if normalized > max_rate {
        return Err(ApiError::BadRequest(
            "exchange rate exceeds NUMERIC(20,8) maximum".to_string(),
        ));
    }
    Ok(normalized)
}

/// `GET /api/v1/workspaces/{workspace_id}/exchange-rates`
pub async fn list_exchange_rates(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_access_from_auth(&state, &claims, bot.as_ref(), workspace_id).await?;

    let rows = ExchangeRateRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, workspace_id, base_currency, quote_currency, rate::text AS rate_text, \
                effective_at, updated_by \
         FROM workspace_exchange_rates \
         WHERE workspace_id = $1 \
         ORDER BY base_currency ASC, quote_currency ASC",
        vec![workspace_id.into()],
    ))
    .all(&state.db)
    .await?;

    let items: Vec<ExchangeRateResponse> = rows.into_iter().map(ExchangeRateRow::into_response).collect();
    Ok(ApiResponse::success(json!({ "items": items })))
}

/// `PUT /api/v1/workspaces/{workspace_id}/exchange-rates`
pub async fn upsert_exchange_rate(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<UpsertExchangeRateRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let base_currency = normalize_currency_code(&req.base_currency)?;
    let quote_currency = normalize_currency_code(&req.quote_currency)?;
    if base_currency == quote_currency {
        return Err(ApiError::BadRequest(
            "base_currency and quote_currency must be distinct".to_string(),
        ));
    }
    let rate = validate_fx_rate_bounds(req.rate)?;
    let effective_at = match req.effective_at.as_deref().map(str::trim) {
        Some(raw) if !raw.is_empty() => Some(
            Timestamp::parse_rfc3339(raw)
                .map_err(|_| ApiError::BadRequest("effective_at must be a valid RFC3339 timestamp".to_string()))?,
        ),
        _ => None,
    };

    let actor_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let row = ExchangeRateRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO workspace_exchange_rates \
             (workspace_id, base_currency, quote_currency, rate, effective_at, updated_by) \
         VALUES ($1, $2, $3, $4::numeric(20,8), COALESCE($5, now()), $6) \
         ON CONFLICT (workspace_id, base_currency, quote_currency) DO UPDATE SET \
             rate = EXCLUDED.rate, \
             effective_at = EXCLUDED.effective_at, \
             updated_by = EXCLUDED.updated_by \
         RETURNING id, workspace_id, base_currency, quote_currency, rate::text AS rate_text, \
                   effective_at, updated_by",
        vec![
            workspace_id.into(),
            base_currency.into(),
            quote_currency.into(),
            rate.to_string().into(),
            effective_at.into(),
            actor_id.into(),
        ],
    ))
    .one(locks.tx())
    .await?
    .ok_or(ApiError::Internal)?;

    locks.commit().await?;
    Ok(ApiResponse::success(row.into_response()))
}

/// `DELETE /api/v1/workspaces/{workspace_id}/exchange-rates/{rate_id}`
pub async fn delete_exchange_rate(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path((workspace_id, rate_id)): Path<(Uuid, Uuid)>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let result = locks
        .tx()
        .execute(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "DELETE FROM workspace_exchange_rates WHERE workspace_id = $1 AND id = $2",
            vec![workspace_id.into(), rate_id.into()],
        ))
        .await?;

    if result.rows_affected() == 0 {
        return Err(ApiError::not_found("exchange rate not found"));
    }

    locks.commit().await?;
    Ok(ApiResponse::success(json!({ "deleted": true, "id": rate_id })))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn iso_4217_table_is_sorted_and_has_exact_precisions() {
        for pair in ISO_4217_PRECISION.windows(2) {
            let [a, b] = pair else { continue };
            assert!(a.0 < b.0, "currency table not sorted: `{}` >= `{}`", a.0, b.0);
        }
        assert_eq!(minor_unit_precision("JPY").unwrap(), 0);
        assert_eq!(minor_unit_precision("KRW").unwrap(), 0);
        assert_eq!(minor_unit_precision("VND").unwrap(), 0);
        assert_eq!(minor_unit_precision("CLP").unwrap(), 0);
        assert_eq!(minor_unit_precision("ISK").unwrap(), 0);
        assert_eq!(minor_unit_precision("KWD").unwrap(), 3);
        assert_eq!(minor_unit_precision("BHD").unwrap(), 3);
        assert_eq!(minor_unit_precision("OMR").unwrap(), 3);
        assert_eq!(minor_unit_precision("JOD").unwrap(), 3);
        assert_eq!(minor_unit_precision("TND").unwrap(), 3);
        assert_eq!(minor_unit_precision("USD").unwrap(), 2);
        assert_eq!(minor_unit_precision("CNY").unwrap(), 2);
        assert_eq!(minor_unit_precision("EUR").unwrap(), 2);
        assert_eq!(minor_unit_precision("GBP").unwrap(), 2);
        assert!(minor_unit_precision("ZZZ").is_err());
    }

    #[test]
    fn converts_and_aggregates_with_exact_decimal_precision() {
        let mut rates = HashMap::new();
        rates.insert(
            ("USD".to_string(), "JPY".to_string()),
            Decimal::from_str("150.5").unwrap(),
        );
        rates.insert(
            ("EUR".to_string(), "USD".to_string()),
            Decimal::from_str("1.10").unwrap(),
        );
        rates.insert(
            ("USD".to_string(), "KWD".to_string()),
            Decimal::from_str("0.3075").unwrap(),
        );

        // USD -> JPY rounds to 0 decimals
        let jpy = convert_amount(Decimal::from_str("10.01").unwrap(), "USD", "JPY", &rates).unwrap();
        assert_eq!(jpy, Decimal::from_str("1507").unwrap());

        // USD -> KWD rounds to 3 decimals
        let kwd = convert_amount(Decimal::from_str("100").unwrap(), "USD", "KWD", &rates).unwrap();
        assert_eq!(kwd, Decimal::from_str("30.750").unwrap());

        // Cross-currency aggregation into USD using direct (EUR->USD) and inverse (JPY->USD via USD->JPY)
        let items = vec![
            (Decimal::from_str("100.00").unwrap(), "USD"),
            (Decimal::from_str("50.00").unwrap(), "EUR"),
            (Decimal::from_str("1505").unwrap(), "JPY"),
        ];
        let total = aggregate_in_base_currency(&items, "USD", &rates).unwrap();
        assert_eq!(total, Decimal::from_str("165.00").unwrap());
    }

    #[test]
    fn refuses_cross_currency_aggregation_when_fx_snapshot_missing() {
        let rates = HashMap::new();
        let items = vec![
            (Decimal::from_str("100.00").unwrap(), "USD"),
            (Decimal::from_str("50.00").unwrap(), "EUR"),
        ];
        let err = aggregate_in_base_currency(&items, "USD", &rates).unwrap_err();
        assert!(
            matches!(err, ApiError::BadRequest(ref msg) if msg.contains("missing exchange rate snapshot")),
            "unexpected error: {err:?}"
        );
    }

    #[test]
    fn same_currency_aggregation_succeeds_without_fx_rates() {
        let rates = HashMap::new();
        let items = vec![
            (Decimal::from_str("12.34").unwrap(), "USD"),
            (Decimal::from_str("0.66").unwrap(), "USD"),
        ];
        let total = aggregate_in_base_currency(&items, "USD", &rates).unwrap();
        assert_eq!(total, Decimal::from_str("13.00").unwrap());
    }
}
