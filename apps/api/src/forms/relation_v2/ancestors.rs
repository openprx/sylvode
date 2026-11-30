//! Discover the aggregate dependency graph under the project relation fence, before D locks.
//! One write (one transaction) may charge 2,000 units in total across every discovery pass:
//! each planned root and each matching parent/aggregate edge costs one. Every frontier query
//! asks for at most the remaining budget plus one overflow sentinel.
use super::{Reader, Refusal, key};
use crate::{error::ApiError, routes::form::FormResponse};
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const MAX_ANCESTORS: usize = 2_000;

/// Charge `n` units against the write's single budget: every discovery pass of one
/// transaction (relation-v2 and legacy edges at every level, planned roots and the refresh set)
/// shares it, so the whole write is bounded and refused before its first row write.
/// The running total is transaction-local (`sv.relation_work`). Returns what remains.
async fn charge(db: &impl ConnectionTrait, n: usize) -> Result<usize, ApiError> {
    let n = i64::try_from(n).map_err(|_| ApiError::Internal)?;
    let total: i64 = db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT set_config('sv.relation_work',
                (COALESCE(NULLIF(current_setting('sv.relation_work', true), ''), '0')::bigint + $1)::text, true)::bigint AS total",
            [n.into()],
        ))
        .await?
        .ok_or(ApiError::Internal)?
        .try_get("", "total")?;
    let total = usize::try_from(total).map_err(|_| ApiError::Internal)?;
    MAX_ANCESTORS
        .checked_sub(total)
        .ok_or_else(|| Refusal::WorkLimit.error())
}
type Fields = BTreeSet<String>;
type Frontier = BTreeMap<Uuid, Fields>;

// "*" means all stored fields can change (a full recalculation). "+" means an archive or
// restore changes membership in every aggregate. Neither is a valid field key.
const EDGES: &str = "
WITH changes AS (SELECT key::uuid AS id,value AS keys FROM jsonb_each($1)),
edges AS (
 SELECT c.id AS child,p.id AS parent,p.form_id,d
 FROM changes c JOIN form_records s ON s.id=c.id JOIN project_forms sf ON sf.id=s.form_id
 JOIN form_record_links l ON l.source_record_id=c.id AND l.field_id IS NOT NULL
 JOIN form_records p ON p.id=CASE WHEN l.field_id IS NOT NULL THEN l.target_id::uuid END
 AND p.project_id=s.project_id AND p.archived_at IS NULL
 JOIN project_forms f ON f.id=p.form_id AND f.archived_at IS NULL
 CROSS JOIN LATERAL jsonb_array_elements(sf.schema->'fields') rel
 CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d
 WHERE rel->>'field_id'=l.field_id AND rel#>>'{relation,form_key}'=f.key
 AND rel#>>'{relation,reverse,key}'=d#>>'{formula,reverse}' AND d#>>'{formula,op}' LIKE 'rollup!_%' ESCAPE '!'
 AND (c.keys ? '+' OR c.keys ? ('-' || l.field_id || ':' || l.target_id)
 OR (d#>>'{formula,op}' <> 'rollup_count' AND (c.keys ? '*' OR c.keys ? (d#>>'{formula,field}')))
 OR EXISTS (SELECT FROM jsonb_each($3) pred WHERE pred.key=d#>>'{formula,where}'
     AND ((pred.value='null'::jsonb AND c.keys <> '[]'::jsonb)
          OR (pred.value <> '[]'::jsonb AND c.keys ? '*')
          OR c.keys ?| ARRAY(SELECT jsonb_array_elements_text(NULLIF(pred.value,'null'::jsonb))))))
 UNION ALL
 SELECT c.id,p.id,p.form_id,d
 FROM changes c JOIN form_records s ON s.id=c.id JOIN form_record_links l ON l.target_id=c.id::text
 AND l.relation_type='parent_child' AND l.target_type='form_record'
 JOIN form_records p ON p.id=l.source_record_id AND p.project_id=s.project_id AND p.archived_at IS NULL
 JOIN project_forms f ON f.id=p.form_id AND f.archived_at IS NULL
 CROSS JOIN LATERAL jsonb_array_elements(f.schema->'fields') d
 WHERE lower(btrim(d#>>'{formula,relation_key}'))=l.relation_key
 AND d#>>'{formula,op}' IN ('child_count','child_sum','child_min','child_max')
 AND (c.keys ? '+' OR (d#>>'{formula,field}' IS NOT NULL AND (c.keys ? '*' OR c.keys ? lower(btrim(d#>>'{formula,field}')))))
)
SELECT child,parent,form_id,d->>'key' AS output FROM edges LIMIT $2";

#[derive(Default)]
pub struct WritePlan {
    pub(crate) records: Vec<Uuid>,
    ordered: Vec<Uuid>,
    // Directly written rows feed the graph. Only a parent or an explicit refresh root is evaluated.
    pub(super) sources: BTreeSet<Uuid>,
    refresh: BTreeSet<Uuid>,
    edges: BTreeMap<Uuid, BTreeSet<Uuid>>,
}

impl WritePlan {
    pub(super) fn refreshes(self, counters: impl Iterator<Item = Uuid>) -> Vec<Uuid> {
        let mut active = self.refresh;
        active.extend(counters);
        let mut result = Vec::new();
        for id in self.ordered {
            let refresh = active.contains(&id);
            if refresh {
                result.push(id);
            }
            if refresh || self.sources.contains(&id) {
                active.extend(self.edges.get(&id).into_iter().flatten());
            }
        }
        result
    }
}

fn expand_fields(schema: &Value, keys: &mut Fields) -> Result<(), ApiError> {
    if keys.contains("*") || keys.is_empty() {
        return Ok(());
    }
    loop {
        let before = keys.len();
        for field in super::transitions::fields(schema) {
            if field["key"].as_str().is_some_and(|key| keys.contains(key)) {
                continue;
            }
            let args = field.pointer("/formula/args").and_then(Value::as_array);
            let local = args
                .into_iter()
                .flatten()
                .filter_map(|a| a.as_str().or_else(|| a["field"].as_str()));
            let lookup = field
                .get("lookup")
                .map(|cfg| super::lookup::trigger(schema, cfg))
                .transpose()?;
            let computed = if let Some(expr) = field.pointer("/computed/cel").and_then(Value::as_str) {
                sv_rules::compile(expr, sv_rules::Env::Computed)
                    .map_err(|_| Refusal::Configuration.error())?
                    .record_keys()
                    .is_none_or(|deps| !keys.is_disjoint(&deps))
            } else {
                false
            };
            if local.into_iter().any(|arg| keys.contains(arg))
                || computed
                || lookup.is_some_and(|k| keys.contains(k))
                || field.pointer("/rules/normalize").is_some()
                || field.pointer("/rules/transform").is_some()
            {
                keys.insert(key(field, "key")?.to_owned());
            }
        }
        if keys.len() == before {
            return Ok(());
        }
    }
}

// Compile each schema predicate once. Filtering in SQL keeps unrelated filtered counts
// outside the parent-row budget even when many records share that schema.
async fn predicate_inputs(db: &impl ConnectionTrait, project: Uuid) -> Result<Value, ApiError> {
    let rows = db
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT DISTINCT d#>>'{formula,where}' AS expr FROM project_forms f,
         jsonb_array_elements(f.schema->'fields') d WHERE f.project_id=$1 AND f.archived_at IS NULL
         AND d#>>'{formula,where}' IS NOT NULL AND d#>>'{formula,op}' LIKE 'rollup!_%' ESCAPE '!'",
            [project.into()],
        ))
        .await?;
    let mut deps = serde_json::Map::new();
    for row in rows {
        let expr: String = row.try_get("", "expr")?;
        // An invalid stored predicate remains the evaluator's typed configuration error.
        // A predicate that reads the clock can change its result on any member write, so it
        // depends on every member change (null), as the evaluator re-reads `now` each time.
        let keys = sv_rules::compile(&expr, sv_rules::Env::FieldRule)
            .ok()
            .filter(|p| p.variable_keys("now").is_some_and(|k| k.is_empty()))
            .and_then(|p| p.record_keys());
        deps.insert(expr, json!(keys));
    }
    Ok(Value::Object(deps))
}

impl WritePlan {
    async fn discover(
        &mut self,
        db: &impl ConnectionTrait,
        project: Uuid,
        mut frontier: Frontier,
    ) -> Result<(), ApiError> {
        if frontier.is_empty() {
            return Ok(());
        }
        let mut remaining = charge(db, frontier.len()).await?;
        let mut visited = frontier.clone();
        frontier.retain(|_, keys| !keys.is_empty());
        let predicates = if frontier.is_empty() {
            Value::Null
        } else {
            predicate_inputs(db, project).await?
        };
        let mut schemas = BTreeMap::new();
        while !frontier.is_empty() {
            if visited.len() > MAX_ANCESTORS {
                return Err(Refusal::WorkLimit.error());
            }
            let limit = i64::try_from(remaining.saturating_add(1)).map_err(|_| ApiError::Internal)?;
            let rows = db
                .query_all(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    EDGES,
                    [json!(frontier).into(), limit.into(), predicates.clone().into()],
                ))
                .await?;
            remaining = charge(db, rows.len()).await?;
            let mut next = Frontier::new();
            for row in rows {
                let child = row.try_get("", "child")?;
                let parent = row.try_get("", "parent")?;
                self.edges.entry(child).or_default().insert(parent);
                let form: Uuid = row.try_get("", "form_id")?;
                if let std::collections::btree_map::Entry::Vacant(entry) = schemas.entry(form) {
                    entry.insert(crate::routes::form::find_form_with_conn(db, form).await?.schema);
                }
                let mut outputs = Fields::from([row.try_get("", "output")?]);
                expand_fields(schemas.get(&form).ok_or(ApiError::Internal)?, &mut outputs)?;
                let seen = visited.entry(parent).or_default();
                for output in outputs {
                    if !seen.contains("*") && seen.insert(output.clone()) {
                        next.entry(parent).or_default().insert(output);
                    }
                }
            }
            frontier = next;
        }
        // Kahn's order handles diamonds and overlapping roots without re-querying any path.
        let mut incoming: BTreeMap<_, usize> = visited.keys().map(|id| (*id, 0)).collect();
        for parent in self.edges.values().flatten() {
            let count = incoming.entry(*parent).or_default();
            *count = count.saturating_add(1);
        }
        let mut ready: BTreeSet<_> = incoming.iter().filter(|(_, n)| **n == 0).map(|(id, _)| *id).collect();
        while let Some(id) = ready.pop_first() {
            self.ordered.push(id);
            for parent in self.edges.get(&id).into_iter().flatten() {
                let count = incoming.get_mut(parent).ok_or(ApiError::Internal)?;
                *count = count.checked_sub(1).ok_or(ApiError::Internal)?;
                if *count == 0 {
                    ready.insert(*parent);
                }
            }
        }
        if self.ordered.len() != incoming.len() {
            return Err(Refusal::WorkLimit.error());
        }
        self.records.extend(incoming.into_keys());
        self.records.sort_unstable();
        self.records.dedup();
        Ok(())
    }
}

pub async fn refresh_order(
    db: &impl ConnectionTrait,
    project: Uuid,
    ids: &BTreeSet<Uuid>,
) -> Result<Vec<Uuid>, ApiError> {
    let mut plan = WritePlan::default();
    plan.discover(
        db,
        project,
        ids.iter().map(|id| (*id, Fields::from(["*".into()]))).collect(),
    )
    .await?;
    Ok(plan.ordered)
}

pub enum Source<'a> {
    Edit(Uuid, &'a Value),
    Recalculate(Uuid),
    Membership(Uuid),
    Create(Option<&'a super::claim::Claims>),
}

pub enum Family<'a> {
    Prepared(&'a [Uuid]),
    NewLink(Uuid, &'a str),
}

impl<'a> Family<'a> {
    pub fn inline(parent: Option<&'a (Uuid, String)>) -> Self {
        parent.map_or(Self::Prepared(&[]), |(id, relation)| Self::NewLink(*id, relation))
    }
}

pub async fn plan_write(
    tx: &DatabaseTransaction,
    form: &FormResponse,
    reader: &Reader<'_>,
    source: Source<'_>,
    family: Family<'_>,
    input: Option<&Value>,
) -> Result<WritePlan, ApiError> {
    let mut frontier = Frontier::new();
    let mut plan = WritePlan::default();
    let edited = match source {
        Source::Edit(id, patch) => {
            let row = crate::routes::form::find_record_with_lock(tx, id, "").await?;
            let proposed = crate::forms::values::normalize_record_values_with_existing(
                &form.schema,
                patch.clone(),
                Some(&row.values),
            )
            .ok();
            let mut keys: Fields = patch
                .as_object()
                .into_iter()
                .flat_map(|p| p.keys())
                .filter(|name| {
                    proposed.as_ref().is_none_or(|v| v.get(*name) != row.values.get(*name))
                        || super::transitions::fields(&form.schema)
                            .any(|f| f["key"] == name.as_str() && (f["type"] == "payment" || f.get("rules").is_some()))
                })
                .cloned()
                .collect();
            expand_fields(&form.schema, &mut keys)?;
            frontier.insert(id, keys);
            Some(id)
        }
        Source::Recalculate(id) | Source::Membership(id) => {
            let mut keys = Fields::from(["*".to_owned()]);
            if matches!(source, Source::Membership(_)) {
                keys.insert("+".into());
            }
            frontier.insert(id, keys);
            Some(id)
        }
        Source::Create(claims) => {
            for (line, rel, ids) in claims.into_iter().flat_map(super::claim::Claims::candidates) {
                let mut keys = Fields::from([key(rel, "key")?.to_owned()]);
                expand_fields(&line.schema, &mut keys)?;
                for &id in ids {
                    frontier.entry(id).or_default().extend(keys.iter().cloned());
                }
            }
            None
        }
    };
    plan.sources.extend(frontier.keys());
    match family {
        Family::Prepared(ids) => {
            for &id in ids {
                plan.refresh.insert(id);
                frontier.entry(id).or_default();
            }
        }
        Family::NewLink(id, relation) => {
            let row = crate::routes::form::find_record_with_lock(tx, id, "").await?;
            let parent = crate::routes::form::find_form_with_conn(tx, row.form_id).await?;
            let keys = frontier.entry(id).or_default();
            keys.extend(
                super::transitions::fields(&parent.schema)
                    .filter(|f| {
                        f.pointer("/formula/relation_key")
                            .and_then(Value::as_str)
                            .is_some_and(|r| r.trim().eq_ignore_ascii_case(relation))
                    })
                    .filter_map(|f| f["key"].as_str().map(str::to_owned)),
            );
            expand_fields(&parent.schema, keys)?;
            plan.refresh.insert(id);
        }
    }
    let states = super::transitions::fields(&form.schema)
        .filter(|f| f.get("transitions").is_some())
        .filter(|f| {
            edited.is_some_and(|id| {
                frontier
                    .get(&id)
                    .is_some_and(|keys| f["key"].as_str().is_some_and(|k| keys.contains(k)))
            })
        })
        .filter_map(|f| input?.get(f["key"].as_str()?)?.as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    let mut added_links = BTreeSet::new();
    for rel in super::fields(&form.schema) {
        let name = key(rel, "key")?;
        let Some(value) = input.and_then(|v| v.get(name)) else {
            continue;
        };
        let field = key(rel, "field_id")?;
        let current = if let Some(id) = edited {
            super::write::current_ids(tx, id, field).await?
        } else {
            BTreeSet::new()
        };
        // Leave malformed or invisible operations to the writer's normal authorization/refusal.
        let Ok(delta) = super::members::Delta::parse(
            value,
            rel.pointer("/relation/cardinality").and_then(Value::as_str) == Some("many"),
            edited.is_none(),
            &current,
        ) else {
            continue;
        };
        if let Some(id) = edited {
            if !delta.remove.is_empty() || !delta.add.is_empty() {
                let keys = frontier.entry(id).or_default();
                keys.insert(name.to_owned());
                expand_fields(&form.schema, keys)?;
            }
            for removed in &delta.remove {
                frontier.entry(id).or_default().insert(format!("-{field}:{removed}"));
            }
        }
        if delta.add.is_empty() {
            continue;
        }
        let Some(scope) = super::relation_read_scope(tx, reader, form, key(&rel["relation"], "form_key")?).await?
        else {
            continue;
        };
        let rows = scope
            .records(
                tx,
                "r.id=ANY($9)",
                vec![delta.add.into_iter().collect::<Vec<_>>().into()],
                "",
            )
            .await?;
        if !rows.is_empty() {
            added_links.insert(name);
        }
        for row in rows {
            let mut outputs = Fields::new();
            for agg in super::transitions::fields(&scope.form.schema).filter(|f| {
                super::is_rollup(&f["formula"]) && f.pointer("/formula/reverse") == rel.pointer("/relation/reverse/key")
            }) {
                outputs.insert(key(agg, "key")?.to_owned());
                plan.refresh.insert(row.id);
            }
            for effect in rel["effects"].as_array().into_iter().flatten() {
                let when = key(effect, "when")?;
                if when == "link"
                    || (edited.is_none() && when == "create")
                    || when
                        .strip_prefix("state:")
                        .is_some_and(|v| states.iter().any(|s| s == v))
                {
                    outputs.insert(key(effect, "target_field")?.trim().to_ascii_lowercase());
                }
            }
            if !outputs.is_empty() {
                expand_fields(&scope.form.schema, &mut outputs)?;
                frontier.entry(row.id).or_default().extend(outputs);
            }
        }
    }
    // A link-triggered effect on the very same relation applies only to new members.
    // A separate claim trigger can fire on an already linked product.
    let mut indirect = Vec::new();
    if !added_links.is_empty() {
        for rel in super::fields(&form.schema).filter(|f| f.get("effects").is_some()) {
            let name = key(rel, "key")?;
            let cfg = json!({"via":name,"snapshot_on":"link"});
            let trigger = super::lookup::trigger(&form.schema, &cfg)?;
            if trigger != name && added_links.contains(trigger) {
                indirect.push(key(rel, "field_id")?.to_owned());
            }
        }
    }
    let claiming = matches!(source, Source::Create(Some(_)));
    if !plan.sources.is_empty() && (claiming || !states.is_empty() || !indirect.is_empty()) {
        let existing = super::effects::existing_rows(
            tx,
            &plan.sources.iter().copied().collect::<Vec<_>>(),
            &states,
            &indirect,
            claiming,
        )
        .await?;
        plan.records.extend(existing.lines);
        let mut schemas = BTreeMap::new();
        for ((id, form_id), mut keys) in existing.targets {
            if let std::collections::btree_map::Entry::Vacant(entry) = schemas.entry(form_id) {
                entry.insert(crate::routes::form::find_form_with_conn(tx, form_id).await?.schema);
            }
            expand_fields(schemas.get(&form_id).ok_or(ApiError::Internal)?, &mut keys)?;
            frontier.entry(id).or_default().extend(keys);
        }
    }
    plan.discover(tx, form.project_id, frontier).await?;
    Ok(plan)
}
