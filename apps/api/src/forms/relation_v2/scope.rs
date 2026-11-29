//! All target queries start with this tenant, role, installation and site scope.
use crate::{
    error::ApiError,
    extensions::PluginCover,
    forms::{
        permissions::{denied_read_fields_from_policy, normalize_permission_subject_id, role_is_form_admin},
        read_policy::render_record_title,
    },
    routes::form::{FormResponse, RecordResponse},
    site::projection::{Audience, Projection, effective_read, site_fields},
};
use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Default)]
pub enum Reader<'a> {
    ConsoleUser {
        role: &'a str,
        user: Uuid,
    },
    Bot {
        role: &'a str,
        id: Uuid,
    },
    Plugin {
        role: &'a str,
        user: Uuid,
        installation: PluginCover,
    },
    SiteVisitor {
        site: Uuid,
        visitor: Option<Uuid>,
    },
    SiteOperator {
        site: Uuid,
        role: &'a str,
        user: Uuid,
    },
    #[default]
    System,
}

impl<'a> Reader<'a> {
    pub fn console(role: &'a str, user: Uuid, bot: bool) -> Result<Self, ApiError> {
        if let Some(installation) = crate::extensions::current_cover() {
            return Ok(Self::Plugin {
                role,
                user,
                installation,
            });
        }
        if crate::extensions::current().is_some() {
            return Err(super::refused("relation_not_readable"));
        }
        Ok(if bot {
            Self::Bot { role, id: user }
        } else {
            Self::ConsoleUser { role, user }
        })
    }
    const fn role(&self) -> Option<&str> {
        match self {
            Self::ConsoleUser { role, .. }
            | Self::Bot { role, .. }
            | Self::Plugin { role, .. }
            | Self::SiteOperator { role, .. } => Some(role),
            _ => None,
        }
    }
    const fn user(&self) -> Option<Uuid> {
        match self {
            Self::ConsoleUser { user, .. } | Self::Plugin { user, .. } | Self::SiteOperator { user, .. } => Some(*user),
            Self::Bot { id, .. } => Some(*id),
            _ => None,
        }
    }
    const fn site(&self) -> Option<Uuid> {
        match self {
            Self::SiteVisitor { site, .. } | Self::SiteOperator { site, .. } => Some(*site),
            _ => None,
        }
    }
}

pub struct ReadScope {
    pub form: FormResponse,
    params: Vec<sea_orm::Value>,
    pub readable: BTreeSet<String>,
    pub denied: BTreeSet<String>,
    allow_title: bool,
    render_title: bool,
}

const FROM: &str = "FROM form_records r JOIN project_forms f ON f.id=r.form_id
    AND f.workspace_id=r.workspace_id AND f.project_id=r.project_id
    LEFT JOIN form_permissions p ON p.form_id=f.id AND p.subject_type='role' AND p.subject_id=$4
    WHERE f.workspace_id=$1 AND f.project_id=$2 AND ($3::uuid IS NULL OR f.id=$3) AND f.archived_at IS NULL AND r.archived_at IS NULL
    AND p.policy#>'{actions,form.view}' IS DISTINCT FROM 'false'::jsonb
    AND (coalesce(p.policy->>'record_scope','all') NOT IN ('own','owned','created_by_me') OR r.created_by=$5)
    AND (NOT $6 OR (r.source->>'kind'='site' AND r.source->>'site_id'=$7::uuid::text AND r.source->>'site_visitor_id'=$8))
    AND ($7::uuid IS NULL OR EXISTS (SELECT FROM site_bindings b JOIN sites s ON s.id=b.site_id
        WHERE b.form_id=f.id AND s.id=$7 AND s.project_id=f.project_id AND
        CASE WHEN $6 THEN b.projection#>>'{visitor,read,scope}'='own' ELSE b.projection#>>'{operator,read,scope}'='all' END))";

pub async fn relation_read_scope(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    source: &FormResponse,
    form_key: &str,
) -> Result<Option<ReadScope>, ApiError> {
    let role = reader
        .role()
        .filter(|r| !role_is_form_admin(r))
        .map(normalize_permission_subject_id)
        .transpose()?;
    let sql = "SELECT f.*, p.policy FROM project_forms f
        LEFT JOIN form_permissions p ON p.form_id=f.id AND p.subject_type='role' AND p.subject_id=$4
        WHERE f.workspace_id=$1 AND f.project_id=$2 AND f.key=$3 AND f.archived_at IS NULL";
    let args = [
        source.workspace_id.into(),
        source.project_id.into(),
        form_key.into(),
        role.clone().into(),
    ];
    let Some(row) = db
        .query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
        .await?
    else {
        return Ok(None);
    };
    let form = FormResponse::from_query_result(&row, "")?;
    if !allows(db, reader, form.workspace_id, form.project_id, form.id).await? {
        return Ok(None);
    }
    let policy: Option<Value> = row.try_get("", "policy")?;
    if policy
        .as_ref()
        .is_some_and(|p| !crate::forms::permissions::permission_policy_allows(p, "form.view"))
    {
        return Ok(None);
    }
    let mut denied = policy.as_ref().map(denied_read_fields_from_policy).unwrap_or_default();
    // Embedded legacy relations and secret markers are never target display or search values.
    for field in form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if (field["type"] == "secret" || (field["type"] == "relation" && !super::is_relation(field)))
            && let Some(key) = field["key"].as_str()
        {
            denied.insert(key.to_owned());
        }
    }
    let mut readable: BTreeSet<_> = form
        .schema
        .get("fields")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|f| f["type"] != "secret")
        .filter_map(|f| f["key"].as_str())
        .filter(|k| !denied.contains(*k))
        .map(str::to_owned)
        .collect();
    let visitor = matches!(reader, Reader::SiteVisitor { .. });
    let mut allow_title = true;
    if let Some(site) = reader.site() {
        let fields = site_fields(&form.schema)?;
        let mut visible = BTreeSet::new();
        allow_title = false;
        let sql = "SELECT b.projection FROM site_bindings b JOIN sites s ON s.id=b.site_id
            WHERE b.site_id=$1 AND b.form_id=$2 AND s.project_id=$3";
        let args = [site.into(), form.id.into(), form.project_id.into()];
        let (audience, scope) = if visitor {
            (Audience::Visitor, "own")
        } else {
            (Audience::Operator, "all")
        };
        for row in db
            .query_all(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
            .await?
        {
            let projection = Projection::stored(&row.try_get("", "projection")?);
            if let Some(read) = projection.read(audience).filter(|read| read.scope == scope) {
                let effective = effective_read(read, &fields, &form.title_template, &denied);
                allow_title |= effective.title
                    && effective
                        .masked
                        .iter()
                        .all(|k| !form.title_template.contains(&format!("{{{k}}}")));
                visible.extend(effective.fields.into_iter().filter(|k| !effective.masked.contains(k)));
            }
        }
        readable.retain(|k| visible.contains(k));
    }

    Ok(Some(ReadScope {
        params: params(source, reader, Some(form.id), role),
        render_title: !denied.is_empty()
            || reader.site().is_some()
            || super::fields(&form.schema).any(|f| {
                f["key"]
                    .as_str()
                    .is_some_and(|k| form.title_template.contains(&format!("{{{k}}}")))
            }),
        form,
        readable,
        denied,
        allow_title,
    }))
}

impl ReadScope {
    pub const fn search_stored_title(&self) -> bool {
        self.allow_title && !self.render_title
    }

    pub async fn records(
        &self,
        db: &impl ConnectionTrait,
        predicate: &str,
        params: Vec<sea_orm::Value>,
        tail: &str,
    ) -> Result<Vec<RecordResponse>, ApiError> {
        let sql = format!("SELECT r.* {FROM} AND ({predicate}) {tail}");
        let mut values = self.params.clone();
        values.extend(params);
        Ok(
            RecordResponse::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
                .all(db)
                .await?,
        )
    }
    pub async fn count(
        &self,
        db: &impl ConnectionTrait,
        predicate: &str,
        params: Vec<sea_orm::Value>,
    ) -> Result<i64, ApiError> {
        let sql = format!("SELECT count(*) AS n {FROM} AND ({predicate})");
        let mut values = self.params.clone();
        values.extend(params);
        Ok(db
            .query_one(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
            .await?
            .ok_or(ApiError::Internal)?
            .try_get("", "n")?)
    }
    pub fn title(&self, row: &RecordResponse) -> Option<String> {
        self.allow_title.then(|| {
            if self.render_title {
                let mut values = row.values.clone();
                if let Some(m) = values.as_object_mut() {
                    m.retain(|k, _| self.readable.contains(k));
                }
                render_record_title(&self.form.title_template, row.id, &values, &BTreeSet::new())
            } else {
                row.title.clone()
            }
        })
    }
    pub async fn authorize(&self, db: &impl ConnectionTrait, ids: &BTreeSet<Uuid>) -> Result<(), ApiError> {
        let n = self
            .count(db, "r.id=ANY($9)", vec![ids.iter().copied().collect::<Vec<_>>().into()])
            .await?;
        if usize::try_from(n).ok() != Some(ids.len()) {
            return Err(super::refused("relation_not_readable"));
        }
        Ok(())
    }
}

pub async fn verify_filter(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    source: &FormResponse,
    field: &Value,
    value: &str,
) -> Result<Uuid, ApiError> {
    let denied = || super::refused("relation_not_readable");
    if field.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many") {
        return Err(super::refused("relation_not_filterable"));
    }
    let id = value.parse::<Uuid>().map_err(|_| denied())?;
    relation_read_scope(db, reader, source, super::key(&field["relation"], "form_key")?)
        .await?
        .ok_or_else(denied)?
        .authorize(db, &BTreeSet::from([id]))
        .await?;
    Ok(id)
}

fn params(source: &FormResponse, reader: &Reader<'_>, form: Option<Uuid>, role: Option<String>) -> Vec<sea_orm::Value> {
    let visitor_id = match reader {
        Reader::SiteVisitor { visitor, .. } => visitor.map(|id| id.to_string()),
        _ => None,
    };
    vec![
        source.workspace_id.into(),
        source.project_id.into(),
        form.into(),
        role.into(),
        reader.user().into(),
        matches!(reader, Reader::SiteVisitor { .. }).into(),
        reader.site().into(),
        visitor_id.into(),
    ]
}

/// Ad-hoc links name a record without declaring its form. Apply the same predicate to that lookup.
pub async fn resolve_record(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    source: &FormResponse,
    id: Uuid,
) -> Result<RecordResponse, ApiError> {
    let role = reader
        .role()
        .filter(|r| !role_is_form_admin(r))
        .map(normalize_permission_subject_id)
        .transpose()?;
    let mut params = params(source, reader, None, role);
    params.push(id.into());
    let row = RecordResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT r.* {FROM} AND r.id=$9"),
        params,
    ))
    .one(db)
    .await?
    .ok_or_else(|| super::refused("relation_not_readable"))?;
    if !allows(db, reader, row.workspace_id, row.project_id, row.form_id).await? {
        return Err(super::refused("relation_not_readable"));
    }
    Ok(row)
}
async fn allows(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    workspace: Uuid,
    project: Uuid,
    form: Uuid,
) -> Result<bool, ApiError> {
    use crate::{extensions::install::live, middleware::write_credential::WriteCredential};
    let Reader::Plugin { installation, .. } = reader else {
        return Ok(true);
    };
    if !installation.allows(workspace, project, Some(form)) {
        return Ok(false);
    }
    // A queued import can outlive a grant. Its original cover and the live grant both apply.
    if let Ok(WriteCredential::Plugin {
        installation: id,
        generation,
        capability,
        ..
    }) = WriteCredential::current()
    {
        let live = match live::load(db, id).await {
            Ok(loaded) => loaded,
            Err(live::LoadError::Refused(_)) => return Ok(false),
            Err(live::LoadError::Unavailable) => return Err(ApiError::Internal),
        };
        return Ok(live.view.generation == generation
            && live.view.requested.contains(&capability)
            && PluginCover::new(&live.view, &capability).allows(workspace, project, Some(form)));
    }
    Ok(true)
}
