#![cfg(test)]
//! Final review: one relation work budget per write across every discovery pass, refused
//! before the write's first row write (including the tentative insert of a duplicate create).
use super::*;

/// Groups and reports linked by raw SQL: the existing item reaches 10 groups with 150 report
/// parents each (1 + 10 + 1,500 = 1,511 units to plan its merge); `big` has 520 report parents
/// and `small` 480, so a duplicate create linking one of them plans 521 or 481 more units.
async fn graph(state: &AppState) -> (Uuid, FormResponse, Uuid, Uuid, Uuid) {
    let user = create_user(state, "writer").await;
    let tenant = create_tenant(state, "budget", user, "owner").await;
    let via = |target: &str| json!({"field_id":"fld_parents","key":"parents","type":"relation","relation":{"form_key":target,"cardinality":"many","reverse":{"key":"children","display":"list"}}});
    let sum = |input: &str| json!({"field_id":"fld_total","key":"total","type":"formula","formula":{"op":"rollup_sum","reverse":"children","field":input,"scale":0}});
    let reports = form(state, tenant, "reports", json!([sum("total")])).await;
    let groups = form(state, tenant, "groups", json!([via("reports"), sum("qty")])).await;
    let items = create_form(
        state,
        tenant,
        "items",
        json!({"fields":[via("groups"),{"field_id":"fld_quantity","key":"qty","type":"integer"},{"field_id":"fld_name","key":"name","type":"text"}],
            "unique":[{"fields":["name"],"on_conflict":"merge:qty"}]}),
    )
    .await;
    let items = find_form(state, items).await.unwrap();
    let existing = create(state, &items, user, json!({"name":"a","qty":1}))
        .await
        .unwrap()
        .id;
    let (big, small) = (Uuid::new_v4(), Uuid::new_v4());
    state
        .db
        .execute_unprepared(&format!(
            "CREATE TABLE grp AS SELECT i, gen_random_uuid() AS id FROM generate_series(0,9) i;
             INSERT INTO grp VALUES (10,'{big}'),(11,'{small}');
             CREATE TABLE rpt AS SELECT i, gen_random_uuid() AS id,
                CASE WHEN i<1500 THEN i/150 WHEN i<2020 THEN 10 ELSE 11 END AS g FROM generate_series(0,2499) i;
             INSERT INTO form_records(id,workspace_id,project_id,form_id) SELECT id,'{ws}','{pj}','{groups}' FROM grp;
             INSERT INTO form_records(id,workspace_id,project_id,form_id) SELECT id,'{ws}','{pj}','{reports}' FROM rpt;
             INSERT INTO form_record_links(workspace_id,project_id,source_record_id,target_id,field_id,relation_type,target_type,relation_key)
               SELECT '{ws}','{pj}','{existing}',id::text,'fld_parents','relation','form_record','parents' FROM grp WHERE i<10;
             INSERT INTO form_record_links(workspace_id,project_id,source_record_id,target_id,field_id,relation_type,target_type,relation_key)
               SELECT '{ws}','{pj}',g.id,r.id::text,'fld_parents','relation','form_record','parents' FROM rpt r JOIN grp g ON g.i=r.g;",
            ws = tenant.0,
            pj = tenant.1,
            groups = groups.id,
            reports = reports.id,
        ))
        .await
        .unwrap();
    (user, items, existing, big, small)
}

async fn items_named_a(state: &AppState, form: Uuid) -> i64 {
    state
        .db
        .query_one(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT count(*) AS count FROM form_records WHERE form_id=$1 AND values->>'name'='a'",
            [form.into()],
        ))
        .await
        .unwrap()
        .unwrap()
        .try_get("", "count")
        .unwrap()
}

#[tokio::test]
async fn final_duplicate_create_over_the_combined_budget_is_refused_before_any_insert() {
    run_case("final_budget", async |s| {
        let (user, items, existing, big, small) = graph(s).await;
        // Over: 521 (create links `big`) + 1,511 (merge into the existing row) > 2,000.
        s.db.execute_unprepared(
            "CREATE FUNCTION forbid_insert() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RAISE EXCEPTION 'insert before budget check'; END $$;
             CREATE TRIGGER forbid_insert BEFORE INSERT OR UPDATE ON form_records FOR EACH ROW EXECUTE FUNCTION forbid_insert()",
        )
        .await
        .unwrap();
        let error = create(s, &items, user, json!({"name":"a","qty":1,"parents":[big]}))
            .await
            .unwrap_err();
        assert!(
            matches!(
                error,
                ApiError::Coded {
                    code: "relation_work_limit",
                    ..
                }
            ),
            "{error:?}"
        );
        s.db.execute_unprepared("DROP TRIGGER forbid_insert ON form_records").await.unwrap();
        assert_eq!(find_record(s, existing).await.unwrap().values["qty"]["value"], 1);
        assert_eq!(items_named_a(s, items.id).await, 1);
        // Just under: 481 + 1,511 = 1,992 units, so the duplicate merges.
        create(s, &items, user, json!({"name":"a","qty":1,"parents":[small]}))
            .await
            .expect("a write just under the budget succeeds");
        assert_eq!(find_record(s, existing).await.unwrap().values["qty"]["value"], 2);
        assert_eq!(items_named_a(s, items.id).await, 1);
    })
    .await;
}

#[tokio::test]
async fn final_member_edit_reschedules_a_clock_dependent_filtered_count() {
    run_case("final_clock", async |s| {
        let user = create_user(s, "writer").await;
        let tenant = create_tenant(s, "clock", user, "owner").await;
        let parents = form(
            s,
            tenant,
            "parents",
            json!([{"field_id":"fld_count","key":"due","type":"formula",
                "formula":{"op":"rollup_count","reverse":"members","where":"now >= record.cutoff","scale":0}}]),
        )
        .await;
        let members = form(
            s,
            tenant,
            "members",
            json!([{"field_id":"fld_label","key":"label","type":"text"},
                {"field_id":"fld_cutoff","key":"cutoff","type":"integer"},
                {"field_id":"fld_parent","key":"parent","type":"relation","relation":{"form_key":"parents","reverse":{"key":"members","display":"list"}}}]),
        )
        .await;
        let parent = create(s, &parents, user, json!({})).await.unwrap().id;
        let cutoff = platform::timestamp::Timestamp::now().unix_timestamp() + 2;
        let member = create(s, &members, user, json!({"label":"a","cutoff":cutoff,"parent":parent}))
            .await
            .unwrap()
            .id;
        assert_eq!(find_record(s, parent).await.unwrap().values["due"], "0");
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        // The label is not a predicate input, but the predicate reads the clock.
        edit(s, user, member, json!({"label":"b"})).await.unwrap();
        assert_eq!(find_record(s, parent).await.unwrap().values["due"], "1");
    })
    .await;
}
