//! Per-site accounts. A sign-in issues a fresh cookie for the stable account principal.
use axum::{
    Extension,
    extract::State,
    http::{HeaderMap, StatusCode, header},
    response::Response,
};
use platform::app::AppState;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use uuid::Uuid;

use super::{
    http::{ClientAddress, SiteError, SiteJson, ok, set_cookie},
    public::{LoginRequest, login_failed, rate_refusal},
    session::{self, Caller, Token},
    store::SiteRow,
};
use crate::{
    error::ApiError,
    extensions::rules::PreparedRules,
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

fn signed_in(site: &SiteRow, id: Uuid, token: &Token) -> Response {
    let mut response = ok(StatusCode::OK, json!({"visitor":{"id":id}}));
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

/// A valid registration always has the same public acknowledgement.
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
    guard
        .tx()
        .execute(sql(
            "INSERT INTO site_visitor_accounts (site_id,email,password_hash) VALUES ($1,$2,$3)
         ON CONFLICT(site_id,email) DO NOTHING",
            vec![site.id.into(), email.into(), password.into()],
        ))
        .await?;
    guard.commit().await?;
    Ok(ok(StatusCode::ACCEPTED, json!({"message":"Sign in to continue."})))
}

async fn owned_records(db: &impl ConnectionTrait, site: &SiteRow, guest: Uuid) -> Result<Vec<Uuid>, ApiError> {
    let rows = db
        .query_all(sql(
            "SELECT id FROM form_records WHERE project_id=$1 AND owner_principal=$2 ORDER BY id LIMIT 1001",
            vec![site.project_id.into(), json!({"kind":"site_visitor","id":guest}).into()],
        ))
        .await?;
    if rows.len() > 1000 {
        return Err(relation_v2::Refusal::WorkLimit.error());
    }
    rows.iter().map(|row| Ok(row.try_get("", "id")?)).collect()
}

async fn affected_forms(db: &impl ConnectionTrait, ids: &[Uuid]) -> Result<Vec<(Uuid, Value)>, ApiError> {
    let rows = db
        .query_all(sql(
            "SELECT f.id, f.schema FROM project_forms f
         WHERE f.id IN (SELECT form_id FROM form_records WHERE id=ANY($1)) ORDER BY f.id",
            vec![ids.to_vec().into()],
        ))
        .await?;
    rows.iter()
        .map(|r| Ok((r.try_get("", "id")?, r.try_get("", "schema")?)))
        .collect()
}

/// Adopt one anonymous principal on authenticated sign-in. Later sessions retain their
/// independent guest carts. Stage plugin code before taking any transaction locks.
async fn sign_in(
    state: &AppState,
    site: &SiteRow,
    account: Uuid,
    headers: &HeaderMap,
    token: &Token,
) -> Result<(), SiteError> {
    let hash = session::cookie_hash(headers, session::VISITOR_COOKIE);
    let guest = match &hash {
        Some(hash) => state
            .db
            .query_one(sql(
                "SELECT v.id FROM site_visitors v JOIN site_visitor_accounts a ON a.site_id=v.site_id
             WHERE v.site_id=$1 AND v.token_hash=$2 AND v.account_id IS NULL AND a.id=$3 AND a.anonymous_id IS NULL",
                vec![site.id.into(), hash.clone().into(), account.into()],
            ))
            .await?
            .map(|r| r.try_get::<Uuid>("", "id"))
            .transpose()?,
        None => None,
    };
    let forms = if let Some(guest) = guest {
        let ids = owned_records(&state.db, site, guest).await?;
        let plan = relation_v2::ancestor_rows(&state.db, ids, vec![]).await?;
        affected_forms(&state.db, &plan).await?
    } else {
        vec![]
    };
    let rules = PreparedRules::prepare_forms(state, site.workspace_id, site.project_id, &forms).await;
    let guard = locks::begin(&state.db, site.workspace_id, locks::WsMode::Guard)
        .await?
        .projects(&[site.project_id], locks::ProjMode::Key)
        .await?;
    if super::store::site_status_for_share(guard.tx(), site.id).await? != "published" {
        return Err(SiteError::not_found());
    }
    if let (Some(guest), Some(hash)) = (guest, hash) {
        // Site writes pin the guest session before entering R. A concurrent handoff
        // must first finish or release that same session row.
        let tx = guard.tx();
        if super::store::find_visitor(tx, site.id, &hash, false).await? == Some(guest)
            && tx.execute(sql(
                "UPDATE site_visitor_accounts SET anonymous_id=$1 WHERE site_id=$2 AND id=$3 AND anonymous_id IS NULL",
                vec![guest.into(), site.id.into(), account.into()],
            )).await?.rows_affected() == 1
        {
            tx.execute(sql("DELETE FROM site_visitors WHERE site_id=$1 AND id=$2 AND token_hash=$3 AND account_id IS NULL",
                vec![site.id.into(), guest.into(), hash.into()])).await?;
            let guard = guard.relations(site.project_id).await?;
            rules.scope(transfer_owned(guard.tx(), site, guest, account, &forms)).await?;
            issue(guard.tx(), site, account, token).await?;
            guard.commit().await?;
            return Ok(());
        }
    }
    issue(guard.tx(), site, account, token).await?;
    guard.commit().await?;
    Ok(())
}

async fn transfer_owned(
    tx: &DatabaseTransaction,
    site: &SiteRow,
    guest: Uuid,
    account: Uuid,
    prepared: &[(Uuid, Value)],
) -> Result<(), ApiError> {
    let ids = owned_records(tx, site, guest).await?;
    let planned = relation_v2::ancestor_rows(tx, ids.clone(), vec![]).await?;
    let form_ids = prepared.iter().map(|(id, _)| *id).collect::<Vec<_>>();
    locks::lock_relation_forms(tx, &form_ids).await?;
    let forms = affected_forms(tx, &planned).await?;
    for form in &forms {
        if !prepared.contains(form) {
            return Err(ApiError::VersionConflict("form_schema_version_conflict"));
        }
        PreparedRules::scope_form(form.0, PreparedRules::revalidate(tx)).await?;
    }
    locks::lock_record_rows(tx, &planned).await?;
    let parents = relation_v2::parent_ids(tx, &ids).await?;
    for id in ids {
        let row = crate::routes::form::find_record_with_lock(tx, id, "").await?;
        let form = crate::routes::form::find_form_with_lock(tx, row.form_id, "").await?;
        relation_v2::owner::promote_visitor(tx, &form, id, row.values, guest, account).await?;
    }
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
    sign_in(&state, &site, id, &headers, &token).await?;
    rate::login_succeeded(&state.db, LoginBuckets::SITE, &keys).await;
    Ok(signed_in(&site, id, &token))
}
