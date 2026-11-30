#![cfg(test)]
//! Upgrade 0160 on an instance whose forms used owned scope before the owner field existed.
use super::*;
use sea_orm::TransactionTrait;

const UPGRADE: &str = include_str!("../../../../../migrations/0160_form_record_owner.sql");

fn backfill() -> &'static str {
    UPGRADE.find("DO $owners$").map_or(UPGRADE, |start| &UPGRADE[start..])
}

async fn legacy_row(s: &AppState, form: &FormResponse, created_by: Option<Uuid>, source: Value) -> Uuid {
    let id = Uuid::new_v4();
    let tx = s.db.begin().await.unwrap();
    tx.execute_unprepared("SET LOCAL sv.site_writer = 'on'").await.unwrap();
    tx.execute(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "INSERT INTO form_records (id,workspace_id,project_id,form_id,title,values,created_by,source)
         VALUES ($1,$2,$3,$4,'legacy','{\"title\":\"legacy\"}'::jsonb,$5,$6)",
        [
            id.into(),
            form.workspace_id.into(),
            form.project_id.into(),
            form.id.into(),
            created_by.into(),
            source.into(),
        ],
    ))
    .await
    .unwrap();
    tx.commit().await.unwrap();
    id
}

async fn owner_of(s: &AppState, id: Uuid) -> (Option<Value>, Option<Value>) {
    let row =
        s.db.query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT owner_principal, values->'owner' AS stored FROM form_records WHERE id=$1",
            [id.into()],
        ))
        .await
        .unwrap()
        .unwrap();
    (
        row.try_get("", "owner_principal").unwrap(),
        row.try_get("", "stored").unwrap(),
    )
}

#[tokio::test]
async fn b2_upgrade_0160_backfills_legacy_owned_scope_forms() {
    scenario("owner_upgrade", async |s, user, tenant| {
        let legacy = form(
            s,
            tenant,
            "tickets",
            json!({"fields":[{"field_id":"fld_title","key":"title","type":"text"}]}),
        )
        .await;
        set_member_policy(s, tenant, legacy.id, json!({"record_scope":"owned"})).await;
        let site = site(s, &legacy).await;
        let visitor = Uuid::new_v4();
        let console = legacy_row(s, &legacy, Some(user), json!({"type":"user"})).await;
        let submitted = legacy_row(
            s,
            &legacy,
            None,
            json!({"kind":"site","site_id":site.id,"site_visitor_id":visitor,"visitor_actor":visitor}),
        )
        .await;
        let orphan = legacy_row(s, &legacy, None, json!({"type":"import"})).await;
        for _ in 0..2 {
            s.db.execute_unprepared(backfill()).await.expect("0160 owner backfill");
        }
        let upgraded = find_form(s, legacy.id).await.unwrap();
        let owners = upgraded.schema["fields"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|f| f["type"] == "owner")
            .collect::<Vec<_>>();
        assert_eq!(owners.len(), 1, "one owner field after two runs");
        assert_eq!(owners[0]["key"], "owner");
        assert_eq!(owners[0]["owner_can"], json!({"read":true}));
        assert_eq!(upgraded.schema_version, legacy.schema_version + 1);
        let user_owner = json!({"kind":"user","id":user});
        let visitor_owner = json!({"kind":"site_visitor","id":visitor});
        assert_eq!(owner_of(s, console).await, (Some(user_owner.clone()), Some(user_owner)));
        assert_eq!(owner_of(s, submitted).await, (Some(visitor_owner.clone()), Some(visitor_owner)));
        assert_eq!(owner_of(s, orphan).await, (None, None), "no provenance, no owner");
        // The owner guard is active again, and an ordinary update keeps the backfilled owner.
        let forged = s
            .db
            .execute(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "UPDATE form_records SET values=jsonb_set(values,'{owner}',$2) WHERE id=$1",
                [console.into(), json!({"kind":"user","id":Uuid::new_v4()}).into()],
            ))
            .await;
        assert!(forged.is_err(), "owner is server assigned after the upgrade");
        edit(s, user, console, json!({"title":"edited"}))
            .await
            .expect("a backfilled record stays writable");
        assert_eq!(owner_of(s, console).await.0, Some(json!({"kind":"user","id":user})));

        // A form whose owner keys are both taken cannot be mapped: the upgrade refuses loudly.
        let blocked = form(
            s,
            tenant,
            "blocked",
            json!({"fields":[{"field_id":"fld_a","key":"owner","type":"text"},{"field_id":"fld_b","key":"record_owner","type":"text"}]}),
        )
        .await;
        set_member_policy(s, tenant, blocked.id, json!({"record_scope":"owned"})).await;
        let tx = s.db.begin().await.unwrap();
        let refused = tx.execute_unprepared(backfill()).await.expect_err("unmappable owned form");
        assert!(refused.to_string().contains("record_owner are taken"), "{refused}");
        tx.rollback().await.unwrap();
        assert!(
            find_form(s, blocked.id).await.unwrap().schema["fields"]
                .as_array()
                .unwrap()
                .iter()
                .all(|f| f["type"] != "owner")
        );
    })
    .await;
}

#[tokio::test]
async fn b2_owned_scope_requires_an_owner_field() {
    scenario("owner_required", async |s, _user, tenant| {
        let plain = json!({"fields":[{"field_id":"fld_title","key":"title","type":"text"}]});
        let claim = json!({"field_id":"fld_order","key":"order","type":"relation","relation":{"form_key":"orders","reverse":{"key":"lines","display":"list"},"claim":{"form_key":"lines","scope":"own","min":1,"max":10,"match":"true"}}});
        let mut lines = plain.clone();
        lines["fields"].as_array_mut().unwrap().push(claim);
        let issues = crate::forms::rules::check_schema(&lines, None);
        assert!(
            issues.errors.iter().any(|i| i.path.ends_with("/relation/claim")),
            "{issues:?}"
        );
        let form = form(s, tenant, "notes", plain).await;
        set_member_policy(s, tenant, form.id, json!({"record_scope":"owned"})).await;
        let tx = s.db.begin().await.unwrap();
        let refused = crate::forms::relation_v2::check_reverse_keys(&tx, form.project_id, form.id, &form.key, &form.schema)
            .await
            .expect_err("removing the owner under owned scope");
        assert!(format!("{refused:?}").contains("owner_field_required"), "{refused:?}");
        tx.rollback().await.unwrap();
    })
    .await;
}
