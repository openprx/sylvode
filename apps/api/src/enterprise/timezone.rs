//! Multi-timezone support: authoritative IANA timezone validation plus personal and workspace
//! global timezone/currency settings endpoints.

use axum::{
    Extension, Json,
    extract::{Path, State},
    response::IntoResponse,
};
use platform::{app::AppState, auth::JwtClaims};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    enterprise::currency::normalize_currency_code,
    error::ApiError,
    locks::{self, WriterScope, WsMode},
    middleware::bot_auth::{BotAuthContext, BotPermission, ensure_bot_permission, require_workspace_access_from_auth},
    response::ApiResponse,
};

/// Sorted canonical IANA `tzdb` identifiers accepted by Sylvode (covers all standard
/// `Area/Location`, `Area/Region/Location`, `UTC`, and `Etc/*` zones without requiring an
/// external timezone crate).
const CANONICAL_IANA_TIMEZONES: &[&str] = &[
    "Africa/Abidjan",
    "Africa/Accra",
    "Africa/Addis_Ababa",
    "Africa/Algiers",
    "Africa/Asmara",
    "Africa/Bamako",
    "Africa/Bangui",
    "Africa/Banjul",
    "Africa/Bissau",
    "Africa/Blantyre",
    "Africa/Brazzaville",
    "Africa/Bujumbura",
    "Africa/Cairo",
    "Africa/Casablanca",
    "Africa/Ceuta",
    "Africa/Conakry",
    "Africa/Dakar",
    "Africa/Dar_es_Salaam",
    "Africa/Djibouti",
    "Africa/Douala",
    "Africa/El_Aaiun",
    "Africa/Freetown",
    "Africa/Gaborone",
    "Africa/Harare",
    "Africa/Johannesburg",
    "Africa/Juba",
    "Africa/Kampala",
    "Africa/Khartoum",
    "Africa/Kigali",
    "Africa/Kinshasa",
    "Africa/Lagos",
    "Africa/Libreville",
    "Africa/Lome",
    "Africa/Luanda",
    "Africa/Lubumbashi",
    "Africa/Lusaka",
    "Africa/Malabo",
    "Africa/Maputo",
    "Africa/Maseru",
    "Africa/Mbabane",
    "Africa/Mogadishu",
    "Africa/Monrovia",
    "Africa/Nairobi",
    "Africa/Ndjamena",
    "Africa/Niamey",
    "Africa/Nouakchott",
    "Africa/Ouagadougou",
    "Africa/Porto-Novo",
    "Africa/Sao_Tome",
    "Africa/Tripoli",
    "Africa/Tunis",
    "Africa/Windhoek",
    "America/Adak",
    "America/Anchorage",
    "America/Anguilla",
    "America/Antigua",
    "America/Araguaina",
    "America/Argentina/Buenos_Aires",
    "America/Argentina/Catamarca",
    "America/Argentina/Cordoba",
    "America/Argentina/Jujuy",
    "America/Argentina/La_Rioja",
    "America/Argentina/Mendoza",
    "America/Argentina/Rio_Gallegos",
    "America/Argentina/Salta",
    "America/Argentina/San_Juan",
    "America/Argentina/San_Luis",
    "America/Argentina/Tucuman",
    "America/Argentina/Ushuaia",
    "America/Aruba",
    "America/Asuncion",
    "America/Atikokan",
    "America/Bahia",
    "America/Bahia_Banderas",
    "America/Barbados",
    "America/Belem",
    "America/Belize",
    "America/Blanc-Sablon",
    "America/Boa_Vista",
    "America/Bogota",
    "America/Boise",
    "America/Cambridge_Bay",
    "America/Campo_Grande",
    "America/Cancun",
    "America/Caracas",
    "America/Cayenne",
    "America/Cayman",
    "America/Chicago",
    "America/Chihuahua",
    "America/Ciudad_Juarez",
    "America/Costa_Rica",
    "America/Creston",
    "America/Cuiaba",
    "America/Curacao",
    "America/Danmarkshavn",
    "America/Dawson",
    "America/Dawson_Creek",
    "America/Denver",
    "America/Detroit",
    "America/Dominica",
    "America/Edmonton",
    "America/Eirunepe",
    "America/El_Salvador",
    "America/Fort_Nelson",
    "America/Fortaleza",
    "America/Glace_Bay",
    "America/Goose_Bay",
    "America/Grand_Turk",
    "America/Grenada",
    "America/Guadeloupe",
    "America/Guatemala",
    "America/Guayaquil",
    "America/Guyana",
    "America/Halifax",
    "America/Havana",
    "America/Hermosillo",
    "America/Indiana/Indianapolis",
    "America/Indiana/Knox",
    "America/Indiana/Marengo",
    "America/Indiana/Petersburg",
    "America/Indiana/Tell_City",
    "America/Indiana/Vevay",
    "America/Indiana/Vincennes",
    "America/Indiana/Winamac",
    "America/Inuvik",
    "America/Iqaluit",
    "America/Jamaica",
    "America/Juneau",
    "America/Kentucky/Louisville",
    "America/Kentucky/Monticello",
    "America/Kralendijk",
    "America/La_Paz",
    "America/Lima",
    "America/Los_Angeles",
    "America/Lower_Princes",
    "America/Maceio",
    "America/Managua",
    "America/Manaus",
    "America/Marigot",
    "America/Martinique",
    "America/Matamoros",
    "America/Mazatlan",
    "America/Menominee",
    "America/Merida",
    "America/Metlakatla",
    "America/Mexico_City",
    "America/Miquelon",
    "America/Moncton",
    "America/Monterrey",
    "America/Montevideo",
    "America/Montserrat",
    "America/Nassau",
    "America/New_York",
    "America/Nome",
    "America/Noronha",
    "America/North_Dakota/Beulah",
    "America/North_Dakota/Center",
    "America/North_Dakota/New_Salem",
    "America/Nuuk",
    "America/Ojinaga",
    "America/Panama",
    "America/Paramaribo",
    "America/Phoenix",
    "America/Port-au-Prince",
    "America/Port_of_Spain",
    "America/Porto_Velho",
    "America/Puerto_Rico",
    "America/Punta_Arenas",
    "America/Rankin_Inlet",
    "America/Recife",
    "America/Regina",
    "America/Resolute",
    "America/Rio_Branco",
    "America/Santarem",
    "America/Santiago",
    "America/Santo_Domingo",
    "America/Sao_Paulo",
    "America/Scoresbysund",
    "America/Sitka",
    "America/St_Barthelemy",
    "America/St_Johns",
    "America/St_Kitts",
    "America/St_Lucia",
    "America/St_Thomas",
    "America/St_Vincent",
    "America/Swift_Current",
    "America/Tegucigalpa",
    "America/Thule",
    "America/Tijuana",
    "America/Toronto",
    "America/Tortola",
    "America/Vancouver",
    "America/Whitehorse",
    "America/Winnipeg",
    "America/Yakutat",
    "Antarctica/Casey",
    "Antarctica/Davis",
    "Antarctica/DumontDUrville",
    "Antarctica/Macquarie",
    "Antarctica/Mawson",
    "Antarctica/McMurdo",
    "Antarctica/Palmer",
    "Antarctica/Rothera",
    "Antarctica/Syowa",
    "Antarctica/Troll",
    "Antarctica/Vostok",
    "Arctic/Longyearbyen",
    "Asia/Aden",
    "Asia/Almaty",
    "Asia/Amman",
    "Asia/Anadyr",
    "Asia/Aqtau",
    "Asia/Aqtobe",
    "Asia/Ashgabat",
    "Asia/Atyrau",
    "Asia/Baghdad",
    "Asia/Bahrain",
    "Asia/Baku",
    "Asia/Bangkok",
    "Asia/Barnaul",
    "Asia/Beirut",
    "Asia/Bishkek",
    "Asia/Brunei",
    "Asia/Chita",
    "Asia/Choibalsan",
    "Asia/Colombo",
    "Asia/Damascus",
    "Asia/Dhaka",
    "Asia/Dili",
    "Asia/Dubai",
    "Asia/Dushanbe",
    "Asia/Famagusta",
    "Asia/Gaza",
    "Asia/Hebron",
    "Asia/Ho_Chi_Minh",
    "Asia/Hong_Kong",
    "Asia/Hovd",
    "Asia/Irkutsk",
    "Asia/Jakarta",
    "Asia/Jayapura",
    "Asia/Jerusalem",
    "Asia/Kabul",
    "Asia/Kamchatka",
    "Asia/Karachi",
    "Asia/Kathmandu",
    "Asia/Khandyga",
    "Asia/Kolkata",
    "Asia/Krasnoyarsk",
    "Asia/Kuala_Lumpur",
    "Asia/Kuching",
    "Asia/Kuwait",
    "Asia/Macau",
    "Asia/Magadan",
    "Asia/Makassar",
    "Asia/Manila",
    "Asia/Muscat",
    "Asia/Nicosia",
    "Asia/Novokuznetsk",
    "Asia/Novosibirsk",
    "Asia/Omsk",
    "Asia/Oral",
    "Asia/Phnom_Penh",
    "Asia/Pontianak",
    "Asia/Pyongyang",
    "Asia/Qatar",
    "Asia/Qostanay",
    "Asia/Qyzylorda",
    "Asia/Riyadh",
    "Asia/Sakhalin",
    "Asia/Samarkand",
    "Asia/Seoul",
    "Asia/Shanghai",
    "Asia/Singapore",
    "Asia/Srednekolymsk",
    "Asia/Taipei",
    "Asia/Tashkent",
    "Asia/Tbilisi",
    "Asia/Tehran",
    "Asia/Thimphu",
    "Asia/Tokyo",
    "Asia/Tomsk",
    "Asia/Ulaanbaatar",
    "Asia/Urumqi",
    "Asia/Ust-Nera",
    "Asia/Vientiane",
    "Asia/Vladivostok",
    "Asia/Yakutsk",
    "Asia/Yangon",
    "Asia/Yekaterinburg",
    "Asia/Yerevan",
    "Atlantic/Azores",
    "Atlantic/Bermuda",
    "Atlantic/Canary",
    "Atlantic/Cape_Verde",
    "Atlantic/Faroe",
    "Atlantic/Madeira",
    "Atlantic/Reykjavik",
    "Atlantic/South_Georgia",
    "Atlantic/St_Helena",
    "Atlantic/Stanley",
    "Australia/Adelaide",
    "Australia/Brisbane",
    "Australia/Broken_Hill",
    "Australia/Darwin",
    "Australia/Eucla",
    "Australia/Hobart",
    "Australia/Lindeman",
    "Australia/Lord_Howe",
    "Australia/Melbourne",
    "Australia/Perth",
    "Australia/Sydney",
    "Etc/GMT",
    "Etc/GMT+0",
    "Etc/GMT+1",
    "Etc/GMT+10",
    "Etc/GMT+11",
    "Etc/GMT+12",
    "Etc/GMT+2",
    "Etc/GMT+3",
    "Etc/GMT+4",
    "Etc/GMT+5",
    "Etc/GMT+6",
    "Etc/GMT+7",
    "Etc/GMT+8",
    "Etc/GMT+9",
    "Etc/GMT-0",
    "Etc/GMT-1",
    "Etc/GMT-10",
    "Etc/GMT-11",
    "Etc/GMT-12",
    "Etc/GMT-13",
    "Etc/GMT-14",
    "Etc/GMT-2",
    "Etc/GMT-3",
    "Etc/GMT-4",
    "Etc/GMT-5",
    "Etc/GMT-6",
    "Etc/GMT-7",
    "Etc/GMT-8",
    "Etc/GMT-9",
    "Etc/UTC",
    "Europe/Amsterdam",
    "Europe/Andorra",
    "Europe/Astrakhan",
    "Europe/Athens",
    "Europe/Belgrade",
    "Europe/Berlin",
    "Europe/Bratislava",
    "Europe/Brussels",
    "Europe/Bucharest",
    "Europe/Budapest",
    "Europe/Busingen",
    "Europe/Chisinau",
    "Europe/Copenhagen",
    "Europe/Dublin",
    "Europe/Gibraltar",
    "Europe/Guernsey",
    "Europe/Helsinki",
    "Europe/Isle_of_Man",
    "Europe/Istanbul",
    "Europe/Jersey",
    "Europe/Kaliningrad",
    "Europe/Kirov",
    "Europe/Kyiv",
    "Europe/Lisbon",
    "Europe/Ljubljana",
    "Europe/London",
    "Europe/Luxembourg",
    "Europe/Madrid",
    "Europe/Malta",
    "Europe/Mariehamn",
    "Europe/Minsk",
    "Europe/Monaco",
    "Europe/Moscow",
    "Europe/Oslo",
    "Europe/Paris",
    "Europe/Podgorica",
    "Europe/Prague",
    "Europe/Riga",
    "Europe/Rome",
    "Europe/Samara",
    "Europe/San_Marino",
    "Europe/Sarajevo",
    "Europe/Saratov",
    "Europe/Simferopol",
    "Europe/Skopje",
    "Europe/Sofia",
    "Europe/Stockholm",
    "Europe/Tallinn",
    "Europe/Tirane",
    "Europe/Ulyanovsk",
    "Europe/Vaduz",
    "Europe/Vatican",
    "Europe/Vienna",
    "Europe/Vilnius",
    "Europe/Volgograd",
    "Europe/Warsaw",
    "Europe/Zagreb",
    "Europe/Zurich",
    "Indian/Antananarivo",
    "Indian/Chagos",
    "Indian/Christmas",
    "Indian/Cocos",
    "Indian/Comoro",
    "Indian/Kerguelen",
    "Indian/Mahe",
    "Indian/Maldives",
    "Indian/Mauritius",
    "Indian/Mayotte",
    "Indian/Reunion",
    "Pacific/Apia",
    "Pacific/Auckland",
    "Pacific/Bougainville",
    "Pacific/Chatham",
    "Pacific/Chuuk",
    "Pacific/Easter",
    "Pacific/Efate",
    "Pacific/Fakaofo",
    "Pacific/Fiji",
    "Pacific/Funafuti",
    "Pacific/Galapagos",
    "Pacific/Gambier",
    "Pacific/Guadalcanal",
    "Pacific/Guam",
    "Pacific/Honolulu",
    "Pacific/Kanton",
    "Pacific/Kiritimati",
    "Pacific/Kosrae",
    "Pacific/Kwajalein",
    "Pacific/Majuro",
    "Pacific/Marquesas",
    "Pacific/Midway",
    "Pacific/Nauru",
    "Pacific/Niue",
    "Pacific/Norfolk",
    "Pacific/Noumea",
    "Pacific/Pago_Pago",
    "Pacific/Palau",
    "Pacific/Pitcairn",
    "Pacific/Pohnpei",
    "Pacific/Port_Moresby",
    "Pacific/Rarotonga",
    "Pacific/Saipan",
    "Pacific/Tahiti",
    "Pacific/Tarawa",
    "Pacific/Tongatapu",
    "Pacific/Wake",
    "Pacific/Wallis",
    "UTC",
];

/// Validates that `raw` is a canonical IANA timezone identifier.
///
/// Accepts zones such as `UTC`, `Asia/Shanghai`, `Europe/Berlin`, and `America/New_York`, and
/// rejects non-IANA strings such as `Mars/Olympus` or raw offsets like `UTC+8`.
pub fn validate_iana_timezone(raw: &str) -> Result<String, ApiError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return Err(ApiError::BadRequest(
            "timezone must be a valid IANA identifier (1-64 characters)".to_string(),
        ));
    }
    if CANONICAL_IANA_TIMEZONES.binary_search(&trimmed).is_err() {
        return Err(ApiError::BadRequest(format!(
            "unsupported or non-IANA timezone: `{trimmed}`"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validates workspace currency mode (`fixed` or `dynamic`).
pub fn validate_currency_mode(raw: &str) -> Result<&'static str, ApiError> {
    match raw.trim() {
        "fixed" => Ok("fixed"),
        "dynamic" => Ok("dynamic"),
        other => Err(ApiError::BadRequest(format!(
            "currency_mode must be `fixed` or `dynamic`, got `{other}`"
        ))),
    }
}

#[derive(Debug, Serialize)]
pub struct UserTimezoneResponse {
    pub timezone: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateUserTimezoneRequest {
    pub timezone: String,
}

#[derive(Debug, Serialize, FromQueryResult)]
pub struct WorkspaceGlobalSettingsResponse {
    pub workspace_id: Uuid,
    pub default_timezone: String,
    pub base_currency: String,
    pub currency_mode: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateWorkspaceGlobalSettingsRequest {
    pub default_timezone: Option<String>,
    pub base_currency: Option<String>,
    pub currency_mode: Option<String>,
}

/// `GET /api/v1/users/me/timezone`
pub async fn get_my_timezone(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT timezone FROM users WHERE id = $1",
            vec![user_id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".into()))?;
    let timezone = row.try_get::<String>("", "timezone").map_err(|_| ApiError::Internal)?;
    Ok(ApiResponse::success(UserTimezoneResponse { timezone }))
}

/// `PATCH /api/v1/users/me/timezone`
pub async fn update_my_timezone(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    Json(req): Json<UpdateUserTimezoneRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let user_id = Uuid::parse_str(&claims.sub).map_err(|_| ApiError::Unauthorized("invalid access token".into()))?;
    let timezone = validate_iana_timezone(&req.timezone)?;
    let row = state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "UPDATE users SET timezone = $1, updated_at = now() WHERE id = $2 RETURNING timezone",
            vec![timezone.into(), user_id.into()],
        ))
        .await?
        .ok_or_else(|| ApiError::Unauthorized("user not found".into()))?;
    let updated = row.try_get::<String>("", "timezone").map_err(|_| ApiError::Internal)?;
    Ok(ApiResponse::success(UserTimezoneResponse { timezone: updated }))
}

/// `GET /api/v1/workspaces/{workspace_id}/settings/global`
pub async fn get_workspace_global_settings(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    require_workspace_access_from_auth(&state, &claims, bot.as_ref(), workspace_id).await?;

    let row = WorkspaceGlobalSettingsResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id AS workspace_id, default_timezone, base_currency, currency_mode \
         FROM workspaces WHERE id = $1",
        vec![workspace_id.into()],
    ))
    .one(&state.db)
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))?;

    Ok(ApiResponse::success(row))
}

/// `PATCH /api/v1/workspaces/{workspace_id}/settings/global`
pub async fn update_workspace_global_settings(
    State(state): State<AppState>,
    Extension(claims): Extension<JwtClaims>,
    bot: Option<Extension<BotAuthContext>>,
    Path(workspace_id): Path<Uuid>,
    Json(req): Json<UpdateWorkspaceGlobalSettingsRequest>,
) -> Result<impl IntoResponse, ApiError> {
    let bot = bot.map(|Extension(ctx)| ctx);
    if let Some(bot_ctx) = bot.as_ref() {
        ensure_bot_permission(bot_ctx, BotPermission::Admin)?;
    }

    let next_tz = req
        .default_timezone
        .as_deref()
        .map(validate_iana_timezone)
        .transpose()?;
    let next_currency = req.base_currency.as_deref().map(normalize_currency_code).transpose()?;
    let next_mode = req.currency_mode.as_deref().map(validate_currency_mode).transpose()?;

    if next_tz.is_none() && next_currency.is_none() && next_mode.is_none() {
        return Err(ApiError::BadRequest(
            "at least one of default_timezone, base_currency, or currency_mode is required".to_string(),
        ));
    }

    let locks = locks::begin(&state.db, workspace_id, WsMode::Fence).await?;
    let (locks, role) = locks
        .writer(&claims, bot.as_ref(), WriterScope::WorkspaceAdminSeat)
        .await?;
    if !matches!(role.as_str(), "owner" | "admin") {
        return Err(ApiError::forbidden("workspace administrator access required"));
    }

    let updated = WorkspaceGlobalSettingsResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "UPDATE workspaces \
         SET default_timezone = COALESCE($2, default_timezone), \
             base_currency = COALESCE($3, base_currency), \
             currency_mode = COALESCE($4, currency_mode), \
             updated_at = now() \
         WHERE id = $1 \
         RETURNING id AS workspace_id, default_timezone, base_currency, currency_mode",
        vec![
            workspace_id.into(),
            next_tz.into(),
            next_currency.into(),
            next_mode.map(str::to_owned).into(),
        ],
    ))
    .one(locks.tx())
    .await?
    .ok_or_else(|| ApiError::not_found("workspace not found"))?;

    locks.commit().await?;
    Ok(ApiResponse::success(updated))
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn canonical_timezone_table_is_strictly_sorted() {
        for pair in CANONICAL_IANA_TIMEZONES.windows(2) {
            let [a, b] = pair else { continue };
            assert!(a < b, "timezone table not sorted: `{a}` >= `{b}`");
        }
    }

    #[test]
    fn validates_canonical_iana_timezones_and_rejects_invalid() {
        assert_eq!(validate_iana_timezone("UTC").unwrap(), "UTC");
        assert_eq!(validate_iana_timezone("Etc/UTC").unwrap(), "Etc/UTC");
        assert_eq!(validate_iana_timezone("Asia/Shanghai").unwrap(), "Asia/Shanghai");
        assert_eq!(validate_iana_timezone("Europe/Berlin").unwrap(), "Europe/Berlin");
        assert_eq!(
            validate_iana_timezone("America/Argentina/Buenos_Aires").unwrap(),
            "America/Argentina/Buenos_Aires"
        );
        assert!(validate_iana_timezone("Mars/Olympus").is_err());
        assert!(validate_iana_timezone("UTC+8").is_err());
        assert!(validate_iana_timezone("").is_err());
        assert!(validate_iana_timezone("Asia/Nonexistent").is_err());
    }

    #[test]
    fn validates_currency_modes() {
        assert_eq!(validate_currency_mode("fixed").unwrap(), "fixed");
        assert_eq!(validate_currency_mode("dynamic").unwrap(), "dynamic");
        assert!(validate_currency_mode("floating").is_err());
    }
}
