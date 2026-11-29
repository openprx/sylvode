DO $$
DECLARE
    actor uuid := gen_random_uuid();
    ws uuid := gen_random_uuid();
    project uuid := gen_random_uuid();
    hook uuid := gen_random_uuid();
    sprint uuid;
    item uuid;
    scenario text;
    snapshot jsonb;
    sunday timestamptz := '2026-11-22 12:00Z';
    monday timestamptz := '2026-11-23 12:00Z';
    tuesday timestamptz := '2026-11-24 12:00Z';
    wednesday timestamptz := '2026-11-25 12:00Z';
BEGIN
    INSERT INTO users(id,email,password_hash,name) VALUES(actor,'member@cycles.test','!','member');
    INSERT INTO workspaces(id,slug,name,created_by) VALUES(ws,'cycles','Cycles',actor);
    INSERT INTO projects(id,workspace_id,key,name,created_by,type_key) VALUES(project,ws,'CYC','Cycles',actor,'code_project');
    INSERT INTO webhooks(id,workspace_id,name,url,secret,events,created_by)
        VALUES(hook,ws,'history','https://example.invalid','unused','["sprint.updated","sprint.completed"]',actor);

    FOREACH scenario IN ARRAY ARRAY['observed','unobserved','delayed','retained','reopened','created_late','open'] LOOP
        sprint := gen_random_uuid();
        item := gen_random_uuid();
        INSERT INTO sprints(id,project_id,name,status,created_at,updated_at)
            VALUES(sprint,project,scenario,'active',sunday-interval '1 day',sunday);
        INSERT INTO work_items(id,project_id,title,state,sprint_id,created_by,created_at,updated_at)
            VALUES(item,project,scenario,CASE WHEN scenario IN ('retained','reopened','open') THEN 'done' ELSE 'todo' END,
                   CASE WHEN scenario IN ('retained','created_late','open') THEN sprint END,actor,sunday-interval '1 hour',sunday-interval '1 hour');
        IF scenario='reopened' THEN
            UPDATE work_items SET sprint_id=sprint,updated_at=sunday-interval '30 minutes' WHERE id=item;
            INSERT INTO activities(workspace_id,project_id,issue_id,user_id,action,detail,created_at,
                                   resource_type,resource_id,event_type,actor_id,payload)
                VALUES(ws,project,item,actor,'sprint_changed',jsonb_build_object('from',null,'to',sprint),sunday-interval '30 minutes',
                       'issue',item,'sprint_changed',actor,jsonb_build_object('from',null,'to',sprint));
        END IF;
        snapshot := jsonb_build_object('project',jsonb_build_object('id',project),'data',
            jsonb_build_object('sprint',jsonb_build_object('id',sprint,'status','active','updated_at',sunday)));
        IF scenario <> 'unobserved' THEN
            INSERT INTO webhook_deliveries(webhook_id,event_type,payload) VALUES(hook,'sprint.updated',snapshot);
        END IF;
        -- created_late: a legacy create that read its clock Sunday and committed after the close.
        CONTINUE WHEN scenario='open';
        UPDATE sprints SET status='completed',updated_at=monday WHERE id=sprint;
        snapshot := jsonb_set(snapshot,'{data,sprint,status}','"completed"');
        IF scenario IN ('observed','retained','reopened','created_late') THEN
            INSERT INTO webhook_deliveries(webhook_id,event_type,payload)
                VALUES(hook,'sprint.completed',jsonb_set(snapshot,'{data,sprint,updated_at}',to_jsonb(monday)));
        END IF;
        IF scenario='reopened' THEN
            UPDATE work_items SET state='todo',updated_at=tuesday WHERE id=item;
        ELSIF scenario NOT IN ('retained','created_late') THEN
            UPDATE work_items SET sprint_id=sprint,updated_at=tuesday WHERE id=item;
            INSERT INTO activities(workspace_id,project_id,issue_id,user_id,action,detail,created_at,
                                   resource_type,resource_id,event_type,actor_id,payload)
                VALUES(ws,project,item,actor,'sprint_changed',jsonb_build_object('from',null,'to',sprint),tuesday,
                       'issue',item,'sprint_changed',actor,jsonb_build_object('from',null,'to',sprint));
        END IF;
        UPDATE sprints SET name=scenario||' renamed',updated_at=wednesday WHERE id=sprint;
        IF scenario='delayed' THEN
            INSERT INTO webhook_deliveries(webhook_id,event_type,payload)
                VALUES(hook,'sprint.completed',jsonb_set(snapshot,'{data,sprint,updated_at}',to_jsonb(wednesday)));
        END IF;
    END LOOP;
END $$;
