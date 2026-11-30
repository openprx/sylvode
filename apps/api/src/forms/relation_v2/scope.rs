//! All target queries start with this tenant, role, installation and site scope.
use crate::{
    error::ApiError,
    extensions::PluginCover,
    forms::{
        permissions::{denied_read_fields_from_policy, normalize_permission_subject_id, role_is_form_admin},
        read_policy::render_record_title,
    },
    routes::form::{FormResponse, RecordResponse},
    site::projection::{Audience, Projection, ReadProjection, effective_read, typed_site_fields},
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
            return Err(super::Refusal::NotReadable.error());
        }
        Ok(if bot {
            Self::Bot { role, id: user }
        } else {
            Self::ConsoleUser { role, user }
        })
    }
    pub(super) const fn role(&self) -> Option<&str> {
        match self {
            Self::ConsoleUser { role, .. }
            | Self::Bot { role, .. }
            | Self::Plugin { role, .. }
            | Self::SiteOperator { role, .. } => Some(role),
            _ => None,
        }
    }
    pub(super) const fn user(&self) -> Option<Uuid> {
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
    pub(crate) binding_keys: Vec<String>,
    allow_title: bool,
    render_title: bool,
}

const FROM: &str = "FROM form_records r JOIN project_forms f ON f.id=r.form_id
    AND f.workspace_id=r.workspace_id AND f.project_id=r.project_id
    LEFT JOIN form_permissions p ON p.form_id=f.id AND p.subject_type='role' AND p.subject_id=$4
    WHERE f.workspace_id=$1 AND f.project_id=$2 AND ($3::uuid[] IS NULL OR f.id=ANY($3)) AND f.archived_at IS NULL
    AND p.policy#>'{actions,form.view}' IS DISTINCT FROM 'false'::jsonb
    AND (coalesce(p.policy->>'record_scope','all') NOT IN ('own','owned','created_by_me') OR r.owner_principal=jsonb_build_object('kind','user','id',$5::uuid))
    AND (NOT $6 OR EXISTS (SELECT FROM jsonb_array_elements($8::jsonb->'public'->f.id::text) term WHERE r.values @> term)
         OR (($8::jsonb->'own') ? f.id::text AND r.owner_principal=jsonb_build_object('kind','site_visitor','id',$8::jsonb->'visitor') AND jsonb_path_exists(f.schema,'$.fields[*] ? (@.type == \"owner\" && @.owner_can.read == true)')))
    AND ($7::uuid IS NULL OR (($8::jsonb->'bindings') ? f.id::text AND NOT EXISTS (
        SELECT FROM jsonb_each($8::jsonb->'bindings'->f.id::text) pinned WHERE NOT EXISTS (
            SELECT FROM site_bindings b JOIN sites s ON s.id=b.site_id WHERE s.id=$7 AND s.project_id=f.project_id
                AND b.form_id=f.id AND b.binding_key=pinned.key AND b.projection=pinned.value))))";

#[derive(Default)]
struct SiteReads {
    bindings: std::collections::BTreeMap<Uuid, std::collections::BTreeMap<String, Value>>,
    reads: Vec<ReadProjection>,
    own: std::collections::BTreeSet<Uuid>,
    public: std::collections::BTreeMap<Uuid, Vec<Value>>,
}

impl SiteReads {
    async fn load(
        db: &impl ConnectionTrait,
        reader: &Reader<'_>,
        project: Uuid,
        form: Option<Uuid>,
    ) -> Result<Self, ApiError> {
        let mut result = Self::default();
        let Some(site) = reader.site() else { return Ok(result) };
        let (audience, scope) = if matches!(reader, Reader::SiteVisitor { .. }) {
            (Audience::Visitor, "own")
        } else {
            (Audience::Operator, "all")
        };
        let rows = db
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT b.form_id,b.binding_key,b.projection,f.schema FROM site_bindings b JOIN sites s ON s.id=b.site_id JOIN project_forms f ON f.id=b.form_id
             WHERE s.id=$1 AND s.project_id=$2 AND ($3::uuid IS NULL OR b.form_id=$3)",
                [site.into(), project.into(), form.into()],
            ))
            .await?;
        for row in rows {
            let raw = row.try_get("", "projection")?;
            let projection = Projection::stored(&raw);
            if let Some(read) = projection.read(audience) {
                let id: Uuid = row.try_get("", "form_id")?;
                if matches!(audience, Audience::Visitor) && read.scope == "public" {
                    let fields = crate::site::projection::site_fields(&row.try_get("", "schema")?)?;
                    let Some(term) = read.public_condition(&fields) else {
                        continue;
                    };
                    result.public.entry(id).or_default().push(term);
                } else if read.scope != scope {
                    continue;
                } else if let Reader::SiteVisitor { visitor, .. } = reader {
                    let schema = row.try_get("", "schema")?;
                    if read.visitor_terms(&[], &schema, *visitor).is_none() {
                        continue;
                    }
                    result.own.insert(id);
                }
                result.reads.push(read.clone());
                result
                    .bindings
                    .entry(row.try_get("", "form_id")?)
                    .or_default()
                    .insert(row.try_get("", "binding_key")?, raw);
            }
        }
        Ok(result)
    }
}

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
    if allowed_forms(db, reader, source)
        .await?
        .is_some_and(|ids| !ids.contains(&form.id))
    {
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
    let mut site = SiteReads::load(db, reader, form.project_id, Some(form.id)).await?;
    let mut allow_title = true;
    if reader.site().is_some() {
        if site.reads.is_empty() {
            return Ok(None);
        }
        let fields = typed_site_fields(db, &form).await?;
        // Embedded titles and lookup targets read the raw row, before per-row CEL verification.
        denied.extend(
            fields
                .iter()
                .filter(|f| f.verify_computed || f.field_type == "image")
                .map(|f| f.key.clone()),
        );
        let mut visible = BTreeSet::new();
        allow_title = false;
        // An embedded value has no binding key. Differently scoped grants may only
        // contribute fields common to every grant that could admit the target.
        let mixed = site.reads.first().is_some_and(|first| {
            site.reads
                .iter()
                .any(|r| r.scope != first.scope || r.predicate != first.predicate)
        });
        for (index, read) in site.reads.iter().enumerate() {
            let effective = effective_read(read, &fields, &form.title_template, &denied);
            let title = effective.title
                && effective
                    .masked
                    .iter()
                    .all(|k| !form.title_template.contains(&format!("{{{k}}}")));
            let keys = effective.fields.into_iter().filter(|k| !effective.masked.contains(k));
            if mixed && index > 0 {
                let keep: BTreeSet<_> = keys.collect();
                visible.retain(|k| keep.contains(k));
                allow_title &= title;
            } else {
                visible.extend(keys);
                allow_title |= title;
            }
        }
        denied.extend(readable.difference(&visible).cloned());
        readable.retain(|k| visible.contains(k));
    }

    Ok(Some(ReadScope {
        params: params(source, reader, Some(vec![form.id]), role, &site),
        binding_keys: site
            .bindings
            .remove(&form.id)
            .into_iter()
            .flat_map(std::collections::BTreeMap::into_keys)
            .collect(),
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
    pub(super) async fn unclaimed(
        &self,
        db: &impl ConnectionTrait,
        reader: &Reader<'_>,
        field_id: &str,
        new_id: Uuid,
        max: i64,
    ) -> Result<Vec<Uuid>, ApiError> {
        let owner = match reader {
            Reader::SiteVisitor { visitor: Some(_), .. } => {
                "r.owner_principal=jsonb_build_object('kind','site_visitor','id',$8::jsonb->'visitor') AND jsonb_path_exists(f.schema,'$.fields[*] ? (@.type == \"owner\" && @.owner_can.read == true)')"
            }
            Reader::ConsoleUser { .. } | Reader::SiteOperator { .. } | Reader::Plugin { .. } | Reader::Bot { .. } => {
                "r.owner_principal=jsonb_build_object('kind','user','id',$5::uuid)"
            }
            _ => return Ok(Vec::new()),
        };
        let sql = format!(
            "SELECT r.id {FROM} AND r.archived_at IS NULL AND r.form_id=$9 AND r.id<>$12 AND {owner}
            AND NOT EXISTS (SELECT FROM form_record_links l WHERE l.source_record_id=r.id AND l.field_id=$10)
            ORDER BY r.id LIMIT $11"
        );
        let mut args = self.params.clone();
        args.extend([
            self.form.id.into(),
            field_id.into(),
            max.checked_add(1).ok_or(ApiError::Internal)?.into(),
            new_id.into(),
        ]);
        db.query_all(Statement::from_sql_and_values(DbBackend::Postgres, sql, args))
            .await?
            .iter()
            .map(|r| Ok(r.try_get("", "id")?))
            .collect()
    }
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
        self.select_records(db, predicate, params, tail, false).await
    }

    pub async fn source_records(
        &self,
        db: &impl ConnectionTrait,
        ids: Vec<Uuid>,
        include_archived: bool,
    ) -> Result<Vec<RecordResponse>, ApiError> {
        self.select_records(db, "r.id=ANY($9)", vec![ids.into()], "", include_archived)
            .await
    }

    async fn select_records(
        &self,
        db: &impl ConnectionTrait,
        predicate: &str,
        params: Vec<sea_orm::Value>,
        tail: &str,
        include_archived: bool,
    ) -> Result<Vec<RecordResponse>, ApiError> {
        let active = if include_archived {
            ""
        } else {
            "AND r.archived_at IS NULL"
        };
        let sql = format!("SELECT r.* {FROM} {active} AND ({predicate}) {tail}");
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
        let sql = format!("SELECT count(*) AS n {FROM} AND r.archived_at IS NULL AND ({predicate})");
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
            return Err(super::Refusal::NotReadable.error());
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
    let denied = || super::Refusal::NotReadable.error();
    if field.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many") {
        return Err(super::Refusal::NotFilterable.error());
    }
    let id = value.parse::<Uuid>().map_err(|_| denied())?;
    relation_read_scope(db, reader, source, super::key(&field["relation"], "form_key")?)
        .await?
        .ok_or_else(denied)?
        .authorize(db, &BTreeSet::from([id]))
        .await?;
    Ok(id)
}

fn params(
    source: &FormResponse,
    reader: &Reader<'_>,
    form: Option<Vec<Uuid>>,
    role: Option<String>,
    site: &SiteReads,
) -> Vec<sea_orm::Value> {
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
        serde_json::json!({"visitor":visitor_id,"bindings":site.bindings,"public":site.public,"own":site.own}).into(),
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
    let allowed = allowed_forms(db, reader, source).await?;
    let site = SiteReads::load(db, reader, source.project_id, None).await?;
    let mut params = params(
        source,
        reader,
        allowed.map(|ids| ids.into_iter().collect()),
        role,
        &site,
    );
    params.push(id.into());
    RecordResponse::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        format!("SELECT r.* {FROM} AND r.archived_at IS NULL AND r.id=$9"),
        params,
    ))
    .one(db)
    .await?
    .ok_or_else(|| super::Refusal::NotReadable.error())
}

/// Intersect the captured and current grants before selecting any record.
async fn allowed_forms(
    db: &impl ConnectionTrait,
    reader: &Reader<'_>,
    source: &FormResponse,
) -> Result<Option<BTreeSet<Uuid>>, ApiError> {
    use crate::{extensions::install::live, middleware::write_credential::WriteCredential};
    let Reader::Plugin { installation, .. } = reader else {
        return Ok(None);
    };
    let captured = installation.forms_in_project(source.workspace_id, source.project_id);
    let Ok(WriteCredential::Plugin {
        installation: id,
        generation,
        capability,
        ..
    }) = WriteCredential::current()
    else {
        return Ok(captured);
    };
    let loaded = match live::load(db, id).await {
        Ok(loaded) => loaded,
        Err(live::LoadError::Refused(_)) => return Ok(Some(BTreeSet::new())),
        Err(live::LoadError::Unavailable) => return Err(ApiError::Internal),
    };
    if loaded.view.generation != generation || !loaded.view.requested.contains(&capability) {
        return Ok(Some(BTreeSet::new()));
    }
    let live = PluginCover::new(&loaded.view, &capability).forms_in_project(source.workspace_id, source.project_id);
    Ok(match (captured, live) {
        (Some(a), Some(b)) => Some(a.intersection(&b).copied().collect()),
        (a, b) => a.or(b),
    })
}
