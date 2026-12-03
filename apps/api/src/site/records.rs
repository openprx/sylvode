//! Records of a site binding: the read scope of each audience, the list and detail reads with
//! filter, sort and the read-time projection, and the submit/update writers through the C2
//! pipeline (contract C3 sections 6.1, 6.2, 6.6).

use std::collections::BTreeSet;
use std::fmt::Write as _;

use axum::http::StatusCode;
use platform::app::AppState;
use platform::timestamp::Timestamp;
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement, Value as SqlValue};
use serde::Serialize;
use serde_json::{Map, Value, json};
use uuid::Uuid;

use super::http::SiteError;
use super::projection::{
    Audience, EffectiveRead, Projection, RECORD_COLUMNS, SiteField, effective_read, effective_write,
};
use super::session::{Caller, Operator};
use super::store::{self, BindingRow};
use crate::forms::permissions::{form_action_allowed_with_conn, form_record_scope_with_conn};
use crate::forms::read_policy::render_record_title;
use crate::forms::reader_context::ReaderContext;
use crate::forms::rules::write_plan;
use crate::routes::form::{FormResponse, find_form_with_conn};

/// Largest page of a record list.
pub const MAX_PER_PAGE: u64 = 100;

/// One binding as a request sees it: the row, its projection, the bound form and its fields.
pub struct Binding {
    pub(crate) row: BindingRow,
    pub(crate) projection: Projection,
    pub(crate) form: FormResponse,
    pub(crate) fields: Vec<SiteField>,
    reverse: Vec<(String, Value)>,
}

impl Binding {
    /// The binding `key` of the caller's site; a missing binding, or a form that left the site's
    /// project or was archived, is `404`.
    pub(crate) async fn load(db: &impl ConnectionTrait, caller: &Caller, key: &str) -> Result<Self, SiteError> {
        let row = store::load_binding(db, caller.site.id, key)
            .await?
            .ok_or_else(SiteError::not_found)?;
        Self::from_row(db, caller, row).await
    }

    /// Resolve the form and relation metadata for a binding already read from this site.
    pub(super) async fn from_row(
        db: &impl ConnectionTrait,
        caller: &Caller,
        row: BindingRow,
    ) -> Result<Self, SiteError> {
        if row.site_id != caller.site.id {
            return Err(SiteError::not_found());
        }
        let form = find_form_with_conn(db, row.form_id)
            .await
            .map_err(|_| SiteError::not_found())?;
        if form.project_id != caller.site.project_id || form.archived_at.is_some() {
            return Err(SiteError::not_found());
        }
        let reverse = crate::forms::relation_v2::reverses(db, &form).await?;
        let projection = Projection::stored(&row.projection);
        let audience = if caller.operator.is_some() {
            Audience::Operator
        } else {
            Audience::Visitor
        };
        let fields =
            super::projection::reader_fields(db, &form, &reverse, &reader(caller), projection.read(audience)).await?;
        Ok(Self {
            row,
            projection,
            form,
            fields,
            reverse,
        })
    }

    fn log_dropped(&self, read: &EffectiveRead) {
        if read.dropped > 0 {
            tracing::warn!(
                metric = "site_projection_dropped_total",
                site = %self.row.site_id,
                binding = %self.row.binding_key,
                count = read.dropped,
                "site projection fields dropped at read"
            );
        }
    }
}

/// How the caller may read a binding's records.
pub struct ReadAccess {
    pub(crate) read: EffectiveRead,
    scope: Scope,
}

impl ReadAccess {
    pub(super) const fn is_public(&self) -> bool {
        matches!(self.scope, Scope::Public(_))
    }
}

enum Scope {
    /// Records the visitor submitted at this site; no visitor yet means no records.
    Visitor(Option<Uuid>),
    Public(Value),
    /// Every record, or only the operator's own under an "owned" record scope.
    Operator {
        only_owner: Option<Uuid>,
    },
}

/// The operator's own read limits on the form: `form.view`, then the fields their policy excludes.
pub async fn operator_excluded(
    db: &impl ConnectionTrait,
    binding: &Binding,
    operator: &Operator,
) -> Result<BTreeSet<String>, SiteError> {
    if !form_action_allowed_with_conn(db, binding.form.id, &operator.workspace_role, "form.view").await? {
        return Err(SiteError::not_found());
    }
    Ok(operator_write_exclusions(db, &binding.form, &operator.workspace_role).await?)
}

/// The fields an operator's role policy keeps from them on `form`. A site write never reaches one.
pub async fn operator_write_exclusions(
    db: &impl sea_orm::ConnectionTrait,
    form: &FormResponse,
    role: &str,
) -> Result<BTreeSet<String>, crate::error::ApiError> {
    let policy = ReaderContext::new(role).policy(db, form.into()).await?;
    Ok(policy.excluded_fields().clone())
}

/// The write list of one site audience under `projection`: the visitor submit fields, or the
/// operator update fields minus `operator_excluded`. `None` when that audience may not write.
fn write_list(
    projection: &Projection,
    fields: &[SiteField],
    operator_excluded: Option<&BTreeSet<String>>,
) -> Option<Vec<String>> {
    operator_excluded.map_or_else(
        || {
            projection
                .visitor
                .submit
                .as_ref()
                .map(|submit| effective_write(&submit.fields, fields, &BTreeSet::new()))
        },
        |excluded| {
            projection
                .operator
                .update
                .as_ref()
                .map(|update| effective_write(&update.fields, fields, excluded))
        },
    )
}

/// The fields a site caller may write through one binding: the single computation behind the
/// direct site writes and the line patch a checkout claim generates.
pub async fn site_write_fields(
    db: &impl sea_orm::ConnectionTrait,
    projection: &Projection,
    form: &FormResponse,
    fields: &[SiteField],
    operator_role: Option<&str>,
) -> Result<Option<Vec<String>>, crate::error::ApiError> {
    let excluded = match operator_role {
        Some(role) => Some(operator_write_exclusions(db, form, role).await?),
        None => None,
    };
    Ok(write_list(projection, fields, excluded.as_ref()))
}

/// The read access of the caller; `None` when the audience has no read projection.
pub async fn read_access(
    db: &impl ConnectionTrait,
    caller: &Caller,
    binding: &Binding,
) -> Result<Option<ReadAccess>, SiteError> {
    let (audience, excluded) = match &caller.operator {
        Some(operator) => (Audience::Operator, operator_excluded(db, binding, operator).await?),
        None => (Audience::Visitor, BTreeSet::new()),
    };
    let Some(read) = binding.projection.read(audience) else {
        return Ok(None);
    };
    let effective = effective_read(read, &binding.fields, &binding.form.title_template, &excluded);
    binding.log_dropped(&effective);
    let scope = match &caller.operator {
        Some(operator) => {
            let owned = form_record_scope_with_conn(db, binding.form.id, &operator.workspace_role).await? == "owned";
            Scope::Operator {
                only_owner: owned.then_some(operator.user_id),
            }
        }
        None if read.scope == "public" => Scope::Public(
            read.public_condition(&binding.fields)
                .ok_or_else(SiteError::not_found)?,
        ),
        None if read.scope == "own" => Scope::Visitor(caller.visitor_id),
        None => return Ok(None),
    };
    Ok(Some(ReadAccess { read: effective, scope }))
}

/// A record as the site shows it.
#[derive(Debug, Serialize)]
pub struct SiteRecord {
    #[serde(skip_serializing_if = "Option::is_none")]
    capabilities: Option<Value>,
    id: Uuid,
    values: Value,
    title: Option<String>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct RecordRow {
    id: Uuid,
    values: Value,
    created_at: Timestamp,
    updated_at: Timestamp,
}

#[derive(Debug, FromQueryResult)]
struct Count {
    n: i64,
}

/// SQL text and values of a query under construction.
struct Sql {
    text: String,
    values: Vec<SqlValue>,
}

impl Sql {
    fn bind(&mut self, value: impl Into<SqlValue>) -> String {
        self.values.push(value.into());
        format!("${}", self.values.len())
    }
}

/// `form_id`, not archived, inside the caller's scope.
fn scoped_where(sql: &mut Sql, binding: &Binding, _site_id: Uuid, scope: &Scope) -> String {
    let form = sql.bind(binding.form.id);
    let mut clause = format!("form_records.form_id = {form} AND form_records.archived_at IS NULL");
    match scope {
        Scope::Public(condition) => {
            let arg = sql.bind(condition.clone());
            let _ = write!(clause, " AND form_records.values @> {arg}::jsonb");
        }
        Scope::Visitor(None) => clause.push_str(" AND FALSE"),
        Scope::Visitor(Some(visitor)) => {
            let allowed = crate::forms::relation_v2::owner::definition(&binding.form.schema)
                .is_some_and(|f| f.pointer("/owner_can/read") == Some(&Value::Bool(true)));
            if allowed {
                let owner = sql.bind(json!({"kind":"site_visitor","id":visitor}));
                let _ = write!(clause, " AND form_records.owner_principal = {owner}");
            } else {
                clause.push_str(" AND FALSE");
            }
        }
        Scope::Operator { only_owner } => {
            if let Some(user) = only_owner {
                let user = sql.bind(json!({"kind":"user","id":user}));
                let _ = write!(clause, " AND form_records.owner_principal = {user}");
            }
        }
    }
    clause
}

/// A list request: equality filters and one sort key, already parsed.
pub struct ListRequest {
    pub(crate) page: u64,
    pub(crate) per_page: u64,
    pub(crate) mine: bool,
    pub(crate) ranges: Vec<(String, bool, String)>,
    pub(crate) filters: Vec<(String, String)>,
    pub(crate) sort: Option<(String, bool)>,
}

fn not_filterable(key: &str) -> SiteError {
    SiteError::new(
        StatusCode::BAD_REQUEST,
        "field_not_filterable",
        "this field cannot be filtered or sorted here",
    )
    .with_details(json!({ "field": key }))
}

fn range_filter_clause(
    sql: &mut Sql,
    key: &str,
    field_type: &str,
    lower: bool,
    value: &str,
) -> Result<String, SiteError> {
    let name = sql.bind(key.to_owned());
    let bound = sql.bind(value.to_owned());
    let (scalar, ty) = match field_type {
        "number" | "amount" => (
            format!(
                "COALESCE(form_records.values->{name}::text->>'decimal', CASE WHEN jsonb_typeof(form_records.values->{name}::text) IN ('number','string') THEN form_records.values->>{name}::text END)"
            ),
            "numeric",
        ),
        "integer" => (
            format!(
                "COALESCE(form_records.values->{name}::text->>'value', CASE WHEN jsonb_typeof(form_records.values->{name}::text) IN ('number','string') THEN form_records.values->>{name}::text END)"
            ),
            "numeric",
        ),
        "date" => (format!("form_records.values->>{name}::text"), "date"),
        "datetime" => (format!("form_records.values->>{name}::text"), "timestamptz"),
        _ => return Err(not_filterable(key)),
    };
    let op = if lower { ">=" } else { "<=" };
    Ok(format!(
        " AND CASE WHEN pg_input_is_valid({scalar},'{ty}') AND pg_input_is_valid({bound}::text,'{ty}') THEN ({scalar})::{ty} {op} ({bound}::text)::{ty} ELSE false END"
    ))
}

fn sort_sql(sql: &mut Sql, fields: &[SiteField], sort: Option<&(String, bool)>) -> (String, String) {
    let Some((key, descending)) = sort else {
        return (
            String::new(),
            "form_records.created_at DESC, form_records.id".to_string(),
        );
    };
    let direction = if *descending { "DESC" } else { "ASC" };
    let column = RECORD_COLUMNS
        .iter()
        .find(|column| **column == key.as_str() && !fields.iter().any(|field| field.key == *key));
    if let Some(column) = column {
        return (
            String::new(),
            format!("form_records.{column} {direction}, form_records.id"),
        );
    }
    let field_type = fields
        .iter()
        .find(|field| field.key == *key)
        .map(|field| field.field_type.as_str());
    if let Some(kind) = field_type.and_then(crate::forms::record_query::indexed_value_kind) {
        let key_param = sql.bind(key.clone());
        let join = format!(
            " LEFT JOIN form_record_field_index sort_idx ON sort_idx.record_id = form_records.id AND sort_idx.form_id = form_records.form_id AND sort_idx.field_key = {key_param}"
        );
        let value_expr = match kind {
            crate::forms::types::QueryKind::Text => "LOWER(sort_idx.value_text)",
            crate::forms::types::QueryKind::Decimal => "sort_idx.value_decimal",
            crate::forms::types::QueryKind::Bool => "sort_idx.value_bool",
            crate::forms::types::QueryKind::Datetime => "sort_idx.value_datetime",
        };
        return (join, format!("{value_expr} {direction} NULLS LAST, form_records.id"));
    }
    let key_param = sql.bind(key.clone());
    (
        String::new(),
        format!(
            "(CASE jsonb_typeof(form_records.values->{key_param}) WHEN 'object' THEN form_records.values->{key_param}->'value' ELSE form_records.values->{key_param} END) \
             {direction} NULLS LAST, form_records.id"
        ),
    )
}

/// One page of the caller's records.
pub async fn list(
    db: &sea_orm::DatabaseTransaction,
    caller: &Caller,
    binding: &Binding,
    access: &ReadAccess,
    request: &ListRequest,
) -> Result<(Vec<SiteRecord>, i64), SiteError> {
    for (key, _) in &request.filters {
        if !access.read.filter.contains(key) {
            return Err(not_filterable(key));
        }
    }
    if let Some((key, _)) = &request.sort
        && !access.read.sort.contains(key)
    {
        return Err(not_filterable(key));
    }
    let mut sql = Sql {
        text: String::new(),
        values: Vec::new(),
    };
    let mut clause = scoped_where(&mut sql, binding, caller.site.id, &access.scope);
    if request.mine {
        let owner = caller
            .operator
            .as_ref()
            .map(|op| json!({"kind":"user","id":op.user_id}))
            .or_else(|| caller.visitor_id.map(|id| json!({"kind":"site_visitor","id":id})));
        let owner = sql.bind(owner);
        let _ = write!(clause, " AND form_records.owner_principal = {owner}::jsonb");
    }
    for (key, lower, value) in &request.ranges {
        let field = binding
            .fields
            .iter()
            .find(|f| f.key == *key && access.read.filter.contains(key))
            .ok_or_else(|| not_filterable(key))?;
        clause.push_str(&range_filter_clause(&mut sql, key, &field.field_type, *lower, value)?);
    }
    for (key, value) in &request.filters {
        if let Some(f) = crate::forms::relation_v2::fields(&binding.form.schema).find(|f| f["key"] == key.as_str()) {
            let id = crate::forms::relation_v2::verify_filter(db, &reader(caller), &binding.form, f, value).await?;
            let id = sql.bind(id.to_string());
            let field = sql.bind(
                f["field_id"]
                    .as_str()
                    .ok_or(crate::error::ApiError::Internal)?
                    .to_owned(),
            );
            let _ = write!(
                clause,
                " AND EXISTS (SELECT FROM form_record_links l WHERE l.source_record_id=form_records.id AND l.project_id=form_records.project_id AND l.field_id={field} AND l.target_id={id})"
            );
            continue;
        }
        let key = sql.bind(key.clone());
        let value = sql.bind(value.clone());
        let _ = write!(
            clause,
            " AND (CASE jsonb_typeof(form_records.values->{key}) \
               WHEN 'array' THEN jsonb_exists(form_records.values->{key}, {value}) \
               WHEN 'object' THEN form_records.values->{key}->>'value' = {value} \
               ELSE form_records.values->>{key} = {value} END)"
        );
    }
    let count_sql = format!("SELECT count(*)::bigint AS n FROM form_records WHERE {clause}");
    let total = Count::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        count_sql,
        sql.values.clone(),
    ))
    .one(db)
    .await?
    .map_or(0, |row| row.n);
    let (sort_join, order) = sort_sql(&mut sql, &binding.fields, request.sort.as_ref());
    let limit = sql.bind(request.per_page);
    let offset = sql.bind(request.page.saturating_sub(1).saturating_mul(request.per_page));
    sql.text = format!(
        "SELECT form_records.id, form_records.values, form_records.created_at, form_records.updated_at \
         FROM form_records{sort_join} WHERE {clause} \
         ORDER BY {order} LIMIT {limit} OFFSET {offset}"
    );
    let rows = RecordRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql.text,
        sql.values,
    ))
    .all(db)
    .await?;
    let ids: Vec<_> = rows.iter().map(|r| r.id).collect();
    let mut galleries = super::files::galleries(db, binding, &access.read.fields, &ids, None).await?;
    let row_values: Vec<(Uuid, &Value)> = rows.iter().map(|r| (r.id, &r.values)).collect();
    galleries.preload_multiple(db, &binding.form, &row_values).await?;
    let mut shown = Vec::with_capacity(rows.len());
    for row in rows {
        shown.push(present_scoped(db, caller, binding, &access.read, row, 0, &mut galleries).await?);
    }
    Ok((shown, total))
}

/// One record of the caller's scope, or `404`.
pub async fn get(
    db: &sea_orm::DatabaseTransaction,
    caller: &Caller,
    binding: &Binding,
    access: &ReadAccess,
    id: Uuid,
    reverse_offset: u32,
) -> Result<SiteRecord, SiteError> {
    let row = load_scoped(db, caller, binding, &access.scope, id)
        .await?
        .ok_or_else(SiteError::not_found)?;
    let owner = crate::forms::relation_v2::owner::principal(&reader(caller)).is_some_and(|principal| {
        crate::forms::relation_v2::owner::definition(&binding.form.schema)
            .and_then(|f| f.get("key"))
            .and_then(Value::as_str)
            .and_then(|key| row.values.get(key))
            == Some(&principal)
    });
    let mut galleries = super::files::galleries(db, binding, &access.read.fields, &[id], None).await?;
    let mut record = present_scoped(db, caller, binding, &access.read, row, reverse_offset, &mut galleries).await?;
    let (update, delete) = if let Some(operator) = &caller.operator {
        (
            binding.projection.operator.update.is_some()
                && form_action_allowed_with_conn(db, binding.form.id, &operator.workspace_role, "record.update")
                    .await?,
            false,
        )
    } else if caller.visitor_id.is_some() && binding.projection.visitor.submit.is_some() {
        let stored = crate::routes::form::find_record_with_lock(db, id, "").await?;
        let reader = reader(caller);
        let can =
            |action| crate::forms::relation_v2::owner::require_action(db, &reader, &binding.form, &stored, action);
        (can("update").await.is_ok(), can("delete").await.is_ok())
    } else {
        (false, false)
    };
    let writable = if let Some(op) = &caller.operator {
        if update {
            update_fields(binding, &operator_excluded(db, binding, op).await?)
        } else {
            vec![]
        }
    } else {
        submit_fields(binding)
    };
    let actions = super::actions::record_actions(binding, caller, &access.read, &writable, &record.values, owner);
    let mut caps = json!({
        "update": update,
        "delete": delete,
        "transitions": actions.transitions,
        "payment_fields": actions.payment_fields,
    });
    if !actions.transition_requires.is_empty()
        && let Some(obj) = caps.as_object_mut()
    {
        obj.insert("transition_requires".to_owned(), json!(actions.transition_requires));
    }
    record.capabilities = Some(caps);
    Ok(record)
}

pub(super) fn reader(caller: &Caller) -> crate::forms::relation_v2::Reader<'_> {
    use crate::forms::relation_v2::Reader;
    caller.operator.as_ref().map_or(
        Reader::SiteVisitor {
            site: caller.site.id,
            visitor: caller.visitor_id,
        },
        |op| Reader::SiteOperator {
            site: caller.site.id,
            role: &op.workspace_role,
            user: op.user_id,
        },
    )
}

async fn present_scoped(
    db: &impl ConnectionTrait,
    caller: &Caller,
    binding: &Binding,
    read: &EffectiveRead,
    mut row: RecordRow,
    reverse_offset: u32,
    galleries: &mut super::files::Galleries,
) -> Result<SiteRecord, SiteError> {
    let denied = binding
        .fields
        .iter()
        .filter(|f| !read.allows(&f.key))
        .map(|f| f.key.clone())
        .collect();
    crate::forms::relation_v2::present_page(
        db,
        &reader(caller),
        &binding.form,
        row.id,
        &mut row.values,
        &denied,
        &binding.reverse,
        reverse_offset,
    )
    .await?;
    crate::forms::relation_v2::verify_site_outputs(
        &binding.form.schema,
        &binding.fields,
        &read.fields,
        &mut row.values,
    )?;
    galleries.project(db, &binding.form, row.id, &mut row.values).await?;
    Ok(present(binding, read, &row))
}

/// Load the visible record in the caller's read snapshot for a field download.
pub(super) async fn image_values(
    db: &impl ConnectionTrait,
    caller: &Caller,
    binding: &Binding,
    access: &ReadAccess,
    record: Uuid,
) -> Result<Value, SiteError> {
    load_scoped(db, caller, binding, &access.scope, record)
        .await?
        .map(|row| row.values)
        .ok_or_else(SiteError::not_found)
}

async fn load_scoped(
    db: &impl ConnectionTrait,
    caller: &Caller,
    binding: &Binding,
    scope: &Scope,
    id: Uuid,
) -> Result<Option<RecordRow>, SiteError> {
    let mut sql = Sql {
        text: String::new(),
        values: Vec::new(),
    };
    let clause = scoped_where(&mut sql, binding, caller.site.id, scope);
    let id = sql.bind(id);
    sql.text = format!("SELECT id, values, created_at, updated_at FROM form_records WHERE {clause} AND id = {id}");
    Ok(RecordRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        sql.text,
        sql.values,
    ))
    .one(db)
    .await?)
}

/// The values the read projection lets through, masked where the schema says so; record columns
/// come from the row; the title only when all its inputs are readable.
fn present(binding: &Binding, read: &EffectiveRead, row: &RecordRow) -> SiteRecord {
    let values = project_values(
        binding,
        &read.fields,
        &row.values,
        Some((row.created_at, row.updated_at)),
    );
    let title = read.title.then(|| {
        let excluded: BTreeSet<String> = binding
            .fields
            .iter()
            .filter(|field| !read.allows(&field.key))
            .map(|field| field.key.clone())
            .collect();
        render_record_title(&binding.form.title_template, row.id, &row.values, &excluded)
    });
    SiteRecord {
        capabilities: None,
        id: row.id,
        values,
        title,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

pub(super) fn project_values(
    binding: &Binding,
    keys: &[String],
    stored: &Value,
    timestamps: Option<(Timestamp, Timestamp)>,
) -> Value {
    let plan = write_plan(&binding.form.schema).ok();
    let mut out = Map::new();
    for key in keys {
        let Some(field) = binding.fields.iter().find(|field| field.key == *key) else {
            let Some((created_at, updated_at)) = timestamps else {
                continue;
            };
            match key.as_str() {
                "created_at" => out.insert(key.clone(), json!(created_at)),
                "updated_at" => out.insert(key.clone(), json!(updated_at)),
                _ => None,
            };
            continue;
        };
        let Some(value) = stored.get(key) else { continue };
        let value = if field.masked {
            plan.as_ref()
                .and_then(|plan| plan.field(key))
                .and_then(|field_plan| {
                    field_plan
                        .mask
                        .as_ref()
                        .and_then(|mask| field_plan.ty.mask(&field_plan.field, value, mask))
                })
                .unwrap_or(Value::Null)
        } else {
            value.clone()
        };
        out.insert(key.clone(), value);
    }
    Value::Object(out)
}

/// Keys the audience may write, in projection terms; anything else is refused before the pipeline.
pub fn ensure_writable(values: &Map<String, Value>, allowed: &[String]) -> Result<(), SiteError> {
    let refused: Vec<&String> = values.keys().filter(|key| !allowed.contains(*key)).collect();
    if refused.is_empty() {
        Ok(())
    } else {
        Err(SiteError::new(
            StatusCode::BAD_REQUEST,
            "field_not_allowed",
            "these fields cannot be written here",
        )
        .with_details(json!({ "fields": refused })))
    }
}

/// The submit fields of the visitor projection that still qualify.
pub fn submit_fields(binding: &Binding) -> Vec<String> {
    write_list(&binding.projection, &binding.fields, None).unwrap_or_default()
}

/// The update fields of the operator projection that still qualify, minus the fields the
/// operator's own policy keeps from them (`excluded`).
pub fn update_fields(binding: &Binding, excluded: &BTreeSet<String>) -> Vec<String> {
    write_list(&binding.projection, &binding.fields, Some(excluded)).unwrap_or_default()
}

/// Field errors of a refused write, limited to the keys the audience may see: an error on any
/// other field is reported as one `constraint_failed` entry without its key.
pub fn redact_field_errors(error: SiteError, visible: &[String]) -> SiteError {
    if error.code() != crate::forms::rules::VALIDATION_FAILED {
        return error;
    }
    error.map_details(|details| {
        let Some(errors) = details.get("errors").and_then(Value::as_array) else {
            return json!({ "errors": [], "truncated": false });
        };
        let mut kept: Vec<Value> = Vec::new();
        let mut hidden = false;
        for item in errors {
            let field = item.get("field").and_then(Value::as_str).unwrap_or_default();
            if visible.iter().any(|key| key == field) {
                let mut item = item.clone();
                if let Some(object) = item.as_object_mut() {
                    object.remove("field_id");
                    object.insert("path".to_string(), json!(format!("/values/{field}")));
                }
                kept.push(item);
            } else {
                hidden = true;
            }
        }
        if hidden {
            kept.push(json!({ "field": null, "code": "constraint_failed" }));
        }
        json!({ "errors": kept, "truncated": details.get("truncated").cloned().unwrap_or(json!(false)) })
    })
}

/// Loads a record of the operator's scope for an update, with the full stored row.
pub async fn load_for_update(
    state: &AppState,
    caller: &Caller,
    binding: &Binding,
    access: &ReadAccess,
    id: Uuid,
) -> Result<crate::routes::form::RecordResponse, SiteError> {
    if load_scoped(&state.db, caller, binding, &access.scope, id)
        .await?
        .is_none()
    {
        return Err(SiteError::not_found());
    }
    crate::routes::form::find_record(state, id)
        .await
        .map_err(|_| SiteError::not_found())
}

/// The binding and authenticated site session used in preflight. Check both again at commit.
pub struct BindingWrite<'a> {
    pub(crate) binding: &'a Binding,
    pub(crate) caller: &'a Caller,
    pub(crate) session_hash: Option<Vec<u8>>,
}

impl BindingWrite<'_> {
    pub(crate) async fn lock(
        &self,
        tx: &sea_orm::DatabaseTransaction,
    ) -> Result<Option<Operator>, crate::error::ApiError> {
        use crate::error::ApiError;
        use sea_orm::ConnectionTrait;
        let changed = || ApiError::forbidden("site binding or write access changed");
        let site = &self.caller.site;
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM projects WHERE id=$1 FOR KEY SHARE",
            [site.project_id.into()],
        ))
        .await?
        .ok_or_else(changed)?;
        tx.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT 1 FROM sites s JOIN site_bindings b ON b.site_id=s.id
             WHERE s.id=$1 AND s.project_id=$2 AND b.binding_key=$3 AND b.form_id=$4 AND b.projection=$5
             AND (s.status='published' OR ($6 AND s.status='draft')) FOR SHARE OF s,b",
            [
                site.id.into(),
                site.project_id.into(),
                self.binding.row.binding_key.clone().into(),
                self.binding.form.id.into(),
                self.binding.row.projection.clone().into(),
                self.caller.operator.is_some().into(),
            ],
        ))
        .await?
        .ok_or_else(changed)?;
        if let Some(operator) = &self.caller.operator {
            let hash = self.session_hash.as_deref().ok_or_else(changed)?;
            let live = super::session::live_operator(tx, site, hash)
                .await?
                .ok_or_else(changed)?;
            if live.user_id != operator.user_id
                || live.role != operator.role
                || live.workspace_role != operator.workspace_role
            {
                return Err(changed());
            }
            return Ok(Some(live));
        }
        if let Some(visitor) = self.caller.visitor_id {
            let (hash, account) = self.caller.visitor_session.as_ref().ok_or_else(changed)?;
            if super::store::find_visitor(tx, site.id, hash, *account).await? != Some(visitor) {
                return Err(changed());
            }
        }
        Ok(None)
    }

    pub(crate) fn visitor_can_read(&self, stored: &Value, visitor: Option<Uuid>) -> bool {
        let Some(read) = self.binding.projection.read(Audience::Visitor) else {
            return false;
        };
        read.visitor_terms(&self.binding.fields, &self.binding.form.schema, visitor)
            .is_some_and(|terms| super::projection::matches_terms(stored, &terms))
    }

    pub(crate) fn check_locked_read(&self, stored: &Value) -> Result<(), crate::error::ApiError> {
        if self.caller.operator.is_none() && !self.visitor_can_read(stored, self.caller.visitor_id) {
            return Err(crate::error::ApiError::not_found("record not found"));
        }
        Ok(())
    }

    pub(crate) async fn project_write_values(
        &self,
        tx: &sea_orm::DatabaseTransaction,
        record: Uuid,
        mut stored: Value,
        visitor: Option<Uuid>,
        timestamps: Option<(Timestamp, Timestamp)>,
    ) -> Result<Value, crate::error::ApiError> {
        let reader = self.caller.operator.as_ref().map_or(
            crate::forms::relation_v2::Reader::SiteVisitor {
                site: self.caller.site.id,
                visitor,
            },
            |op| crate::forms::relation_v2::Reader::SiteOperator {
                site: self.caller.site.id,
                role: &op.workspace_role,
                user: op.user_id,
            },
        );
        let audience = if self.caller.operator.is_some() {
            Audience::Operator
        } else {
            Audience::Visitor
        };
        let Some(read) = self.binding.projection.read(audience) else {
            return Ok(json!({}));
        };
        let form = &self.binding.form;
        let Some(scope) = crate::forms::relation_v2::relation_read_scope(tx, &reader, form, &form.key).await? else {
            return Ok(json!({}));
        };
        if scope.records(tx, "r.id=$9", vec![record.into()], "").await?.is_empty() {
            return Ok(json!({}));
        }
        let excluded = match &self.caller.operator {
            Some(op) => operator_write_exclusions(tx, form, &op.workspace_role).await?,
            None => BTreeSet::new(),
        };
        if self.caller.operator.is_none() && !self.visitor_can_read(&stored, visitor) {
            return Ok(json!({}));
        }
        let keys = effective_read(read, &self.binding.fields, &form.title_template, &excluded).fields;
        let denied = self
            .binding
            .fields
            .iter()
            .filter(|f| !keys.contains(&f.key))
            .map(|f| f.key.clone())
            .collect();
        crate::forms::relation_v2::present(
            tx,
            &reader,
            &self.binding.form,
            record,
            &mut stored,
            &denied,
            &self.binding.reverse,
        )
        .await?;
        crate::forms::relation_v2::verify_site_outputs(&form.schema, &self.binding.fields, &keys, &mut stored)?;
        super::files::galleries(tx, self.binding, &keys, &[record], None)
            .await?
            .project(tx, form, record, &mut stored)
            .await?;
        Ok(project_values(self.binding, &keys, &stored, timestamps))
    }

    pub(crate) fn check_submit_fields(&self, submitted: &Value) -> Result<(), crate::error::ApiError> {
        if self.binding.projection.visitor.submit.is_none() {
            return Err(crate::error::ApiError::forbidden(
                "site binding does not permit submissions",
            ));
        }
        check_submitted(submitted, &submit_fields(self.binding))
    }

    /// Recheck the writable projection under the binding lock.
    pub(crate) async fn update_projection(
        &self,
        tx: &sea_orm::DatabaseTransaction,
        submitted: &Value,
    ) -> Result<(), crate::error::ApiError> {
        use crate::error::ApiError;
        let forbidden = || ApiError::forbidden("site binding does not permit this write");
        let Some(op) = self.caller.operator.as_ref() else {
            self.binding.projection.read(Audience::Visitor).ok_or_else(forbidden)?;
            return self.check_submit_fields(submitted);
        };
        self.binding.projection.read(Audience::Operator).ok_or_else(forbidden)?;
        if self.binding.projection.operator.update.is_none()
            || !crate::forms::permissions::form_action_allowed_with_conn(
                tx,
                self.binding.form.id,
                &op.workspace_role,
                "form.view",
            )
            .await?
        {
            return Err(forbidden());
        }
        let excluded = operator_write_exclusions(tx, &self.binding.form, &op.workspace_role).await?;
        let allowed = update_fields(self.binding, &excluded);
        check_submitted(submitted, &allowed)
    }
}

fn check_submitted(submitted: &Value, allowed: &[String]) -> Result<(), crate::error::ApiError> {
    if submitted
        .as_object()
        .is_none_or(|v| v.keys().any(|key| !allowed.contains(key)))
    {
        return Err(crate::error::ApiError::forbidden(
            "site binding does not permit this write",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::site::projection::site_fields;

    fn test_fields() -> Vec<SiteField> {
        let schema = json!({
            "version": "sv.form.schema.v2",
            "fields": [
                { "field_id": "f_000001", "key": "title", "label": "Title", "type": "text" },
                { "field_id": "f_000002", "key": "price", "label": "Price", "type": "amount", "currency": "USD" },
                { "field_id": "f_000003", "key": "quantity", "label": "Quantity", "type": "number" },
                { "field_id": "f_000004", "key": "stock", "label": "Stock", "type": "integer" },
                { "field_id": "f_000005", "key": "placed_at", "label": "Placed", "type": "datetime" },
                { "field_id": "f_000006", "key": "due_date", "label": "Due", "type": "date" },
                { "field_id": "f_000007", "key": "featured", "label": "Featured", "type": "boolean" }
            ]
        });
        site_fields(&schema).expect("valid schema")
    }

    #[test]
    fn sort_sql_uses_typed_index_columns_for_numeric_datetime_and_text_fields() {
        let fields = test_fields();

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let (join, order) = sort_sql(&mut sql, &fields, Some(&("price".to_string(), false)));
        assert!(join.contains("LEFT JOIN form_record_field_index sort_idx"));
        assert_eq!(order, "sort_idx.value_decimal ASC NULLS LAST, form_records.id");
        assert_eq!(sql.values.len(), 1);

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let (join, order) = sort_sql(&mut sql, &fields, Some(&("quantity".to_string(), true)));
        assert!(join.contains("form_record_field_index sort_idx"));
        assert_eq!(order, "sort_idx.value_decimal DESC NULLS LAST, form_records.id");

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let (join, order) = sort_sql(&mut sql, &fields, Some(&("placed_at".to_string(), true)));
        assert!(join.contains("form_record_field_index sort_idx"));
        assert_eq!(order, "sort_idx.value_datetime DESC NULLS LAST, form_records.id");

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let (join, order) = sort_sql(&mut sql, &fields, Some(&("title".to_string(), false)));
        assert!(join.contains("form_record_field_index sort_idx"));
        assert_eq!(order, "LOWER(sort_idx.value_text) ASC NULLS LAST, form_records.id");

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let (join, order) = sort_sql(&mut sql, &fields, Some(&("featured".to_string(), false)));
        assert!(join.contains("form_record_field_index sort_idx"));
        assert_eq!(order, "sort_idx.value_bool ASC NULLS LAST, form_records.id");

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let (join, order) = sort_sql(&mut sql, &fields, Some(&("created_at".to_string(), true)));
        assert!(join.is_empty());
        assert_eq!(order, "form_records.created_at DESC, form_records.id");
    }

    #[test]
    fn range_filter_supports_numeric_date_and_datetime_with_typed_casts() {
        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let amount = range_filter_clause(&mut sql, "price", "amount", true, "19.99").expect("amount range");
        assert!(amount.contains("'numeric'"));
        assert!(amount.contains(">="));
        assert!(amount.contains("->>'decimal'"));

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let dt = range_filter_clause(&mut sql, "placed_at", "datetime", false, "2026-12-03T10:00:00Z")
            .expect("datetime range");
        assert!(dt.contains("'timestamptz'"));
        assert!(dt.contains("<="));

        let mut sql = Sql {
            text: String::new(),
            values: Vec::new(),
        };
        let err = range_filter_clause(&mut sql, "title", "text", true, "a");
        assert!(err.is_err());
    }
}
