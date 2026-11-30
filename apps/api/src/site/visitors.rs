//! Per-site accounts. A sign-in issues a fresh cookie for the stable account principal.
use axum::{
    Extension,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::json;
use uuid::Uuid;

use super::{
    http::{ClientAddress, SiteError, SiteJson, ok, set_cookie},
    public::{LoginRequest, login_failed, rate_refusal},
    session::{self, Caller, Token},
    store::SiteRow,
};
use crate::{
    error::ApiError,
    forms::relation_v2,
    locks,
    oauth::rate::{self, LoginBuckets, LoginKeys, RateBucket, RateKey},
    routes::auth,
};

fn sql(query: &str, args: Vec<sea_orm::Value>) -> Statement {
    Statement::from_sql_and_values(DbBackend::Postgres, query, args)
}

fn admit(site: &SiteRow, headers: &HeaderMap, op: &str) -> Result<(), SiteError> {
    if !site.is_published() {
        return Err(SiteError::not_found());
    }
    Caller::anonymous(site.clone()).admit(op)?;
    if !crate::config::runtime().site.cookie_insecure
        && headers
            .get(header::ORIGIN)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| s.starts_with("http://"))
    {
        return Err(SiteError::new(
            StatusCode::FORBIDDEN,
            "https_required",
            "sign-in needs HTTPS",
        ));
    }
    Ok(())
}

async fn issue(db: &impl ConnectionTrait, site: &SiteRow, account: Uuid, token: &Token) -> Result<(), ApiError> {
    db.execute(sql(
        "INSERT INTO site_visitors(site_id,account_id,token_hash) VALUES ($1,$2,$3)",
        vec![site.id.into(), account.into(), token.hash.clone().into()],
    ))
    .await?;
    Ok(())
}

fn signed_in(site: &SiteRow, id: Uuid, token: &Token, status: StatusCode) -> Response {
    let mut response = ok(status, json!({"visitor":{"id":id}}));
    set_cookie(&mut response, &session::account_cookie(&token.value, &site.slug));
    response
}

pub(super) async fn end_session(state: &AppState, site: Uuid, hash: Vec<u8>) -> Result<bool, ApiError> {
    Ok(state
        .db
        .execute(sql(
            "DELETE FROM site_visitors WHERE site_id=$1 AND token_hash=$2 AND account_id IS NOT NULL",
            vec![site.into(), hash.into()],
        ))
        .await?
        .rows_affected()
        > 0)
}

/// Create a per-site account and claim the submitting anonymous visitor's cart.
pub async fn register(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    Extension(address): Extension<ClientAddress>,
    headers: HeaderMap,
    SiteJson(body): SiteJson<LoginRequest>,
) -> Result<Response, SiteError> {
    admit(&site, &headers, "site.visitors.create")?;
    rate::enforce(
        &state.db,
        RateBucket::VisitorRegisterIp,
        &RateKey::from_text(&address.0),
    )
    .await
    .map_err(rate_refusal)?;
    let email = body.email.trim().to_lowercase();
    if !(8..=72).contains(&body.password.len())
        || email.len() > 254
        || !email
            .split_once('@')
            .is_some_and(|(l, r)| !l.is_empty() && !r.is_empty() && !r.contains('@'))
    {
        return Err(SiteError::new(
            StatusCode::BAD_REQUEST,
            "registration_invalid",
            "invalid email or password",
        ));
    }
    let password = auth::hash_password(body.password).await?;
    let guard = locks::begin(&state.db, site.workspace_id, locks::WsMode::Guard)
        .await?
        .projects(&[site.project_id], locks::ProjMode::Key)
        .await?;
    if super::store::site_status_for_share(guard.tx(), site.id).await? != "published" {
        return Err(SiteError::not_found());
    }
    let previous = if let Some(hash) = session::cookie_hash(&headers, session::VISITOR_COOKIE) {
        guard
            .tx()
            .query_one(sql(
                "DELETE FROM site_visitors WHERE site_id=$1 AND token_hash=$2 AND account_id IS NULL RETURNING id",
                vec![site.id.into(), hash.into()],
            ))
            .await?
            .map(|r| r.try_get::<Uuid>("", "id"))
            .transpose()?
    } else {
        None
    };
    let guard = guard.relations(site.project_id).await?;
    let tx = guard.tx();
    let account = Uuid::new_v4();
    let added = tx
        .execute(sql(
            "INSERT INTO site_visitor_accounts (site_id,id,email,password_hash,anonymous_id)
         VALUES ($1,$2,$3,$4,$5) ON CONFLICT(site_id,email) DO NOTHING",
            vec![
                site.id.into(),
                account.into(),
                email.into(),
                password.into(),
                previous.into(),
            ],
        ))
        .await?;
    if added.rows_affected() != 1 {
        return Err(SiteError::new(
            StatusCode::BAD_REQUEST,
            "registration_invalid",
            "invalid email or password",
        ));
    }
    if let Some(old) = previous {
        transfer_owned(tx, &site, old, account).await?;
    }
    let token = session::new_token();
    issue(tx, &site, account, &token).await?;
    guard.commit().await?;
    Ok(signed_in(&site, account, &token, StatusCode::CREATED))
}

async fn transfer_owned(tx: &DatabaseTransaction, site: &SiteRow, old: Uuid, account: Uuid) -> Result<(), ApiError> {
    // Promote the whole anonymous principal. This preserves both the current cart
    // and legacy submissions, including orders and rows that inherit their owner.
    let rows = tx
        .query_all(sql(
            "SELECT r.id,r.form_id,r.values FROM form_records r
        WHERE r.project_id=$1 AND r.owner_principal=$2 ORDER BY r.id LIMIT 1001",
            vec![site.project_id.into(), json!({"kind":"site_visitor","id":old}).into()],
        ))
        .await?;
    if rows.len() > 1000 {
        return Err(relation_v2::Refusal::WorkLimit.error());
    }
    let form_ids = rows
        .iter()
        .map(|r| r.try_get("", "form_id"))
        .collect::<Result<Vec<Uuid>, _>>()?;
    let ids = rows
        .iter()
        .map(|r| r.try_get("", "id"))
        .collect::<Result<Vec<Uuid>, _>>()?;
    locks::lock_relation_forms(tx, &form_ids).await?;
    locks::lock_record_rows(tx, &ids).await?;
    for ((row, id), form_id) in rows.iter().zip(&ids).zip(&form_ids) {
        let form = crate::routes::form::find_form_with_lock(tx, *form_id, "").await?;
        relation_v2::owner::promote_visitor(tx, &form, *id, row.try_get("", "values")?, old, account).await?;
    }
    let parents = relation_v2::parent_ids(tx, &ids).await?;
    relation_v2::refresh_parents(tx, &parents, None).await
}

/// Sign in using only credentials scoped to this site.
pub async fn login(
    State(state): State<AppState>,
    Extension(site): Extension<SiteRow>,
    Extension(address): Extension<ClientAddress>,
    headers: HeaderMap,
    SiteJson(body): SiteJson<LoginRequest>,
) -> Result<Response, SiteError> {
    admit(&site, &headers, "site.sessions.create/visitor")?;
    let email = body.email.trim().to_lowercase();
    let account_key = format!("visitor\n{}\n{email}", site.id);
    let keys = LoginKeys {
        ip: RateKey::from_text(&format!("visitor\n{}", address.0)),
        pair: RateKey::from_text(&format!("{account_key}\n{}", address.0)),
        account: RateKey::from_text(&account_key),
    };
    let known = rate::login_admit(&state.db, LoginBuckets::SITE, &keys)
        .await
        .map_err(rate_refusal)?;
    let row = state
        .db
        .query_one(sql(
            "SELECT id,password_hash FROM site_visitor_accounts WHERE site_id=$1 AND email=$2",
            vec![site.id.into(), email.into()],
        ))
        .await?;
    let id = if let Some(row) = row {
        let length_ok = body.password.len() <= 72;
        let verified =
            auth::verify_password(body.password, row.try_get("", "password_hash")?, "invalid credentials").await?;
        (length_ok && verified).then_some(row.try_get("", "id")?)
    } else {
        auth::burn_password_check(body.password).await;
        None
    };
    let Some(id) = id else {
        rate::login_failed(&state.db, LoginBuckets::SITE, &keys, known)
            .await
            .map_err(rate_refusal)?;
        return Err(login_failed());
    };
    let token = session::new_token();
    issue(&state.db, &site, id, &token).await?;
    rate::login_succeeded(&state.db, LoginBuckets::SITE, &keys).await;
    Ok(signed_in(&site, id, &token, StatusCode::OK))
}
