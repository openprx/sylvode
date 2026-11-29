use super::{
    AcceptedChange, ApiError, AppState, CollectionCommandType, EmbedIdempotencyBody, ExecuteCommandInput,
    RecordIdPayload, RecordPatchPayload, Uuid, Value, fetch_record_target, json, parse_payload, repository,
};

pub(super) async fn replay_existing_command(
    state: &AppState,
    input: &ExecuteCommandInput,
    workspace_id: Uuid,
    kind: CollectionCommandType,
) -> Result<Option<AcceptedChange>, ApiError> {
    let Some(event) = repository::find_idempotent_event(&state.db, workspace_id, &input.idempotency_key).await? else {
        return Ok(None);
    };
    let (expected_type, expected_aggregate, response_id, result) = match kind {
        CollectionCommandType::FieldCreate
        | CollectionCommandType::FieldUpdate
        | CollectionCommandType::FieldArchive
        | CollectionCommandType::FieldReorder => (
            "flow.schema.changed",
            input.object_id.to_string(),
            input.object_id,
            None,
        ),
        CollectionCommandType::ViewCreate | CollectionCommandType::ViewUpdate | CollectionCommandType::ViewReorder => {
            let view_id = input
                .payload
                .get("view_id")
                .and_then(Value::as_str)
                .and_then(|raw| Uuid::parse_str(raw).ok())
                .ok_or_else(|| ApiError::invalid_update("view_id must be a UUID"))?;
            let event_type = match kind {
                CollectionCommandType::ViewCreate => "flow.view.created",
                CollectionCommandType::ViewUpdate => "flow.view.updated",
                CollectionCommandType::ViewReorder => "flow.view.reordered",
                _ => return Err(ApiError::internal()),
            };
            (event_type, view_id.to_string(), input.object_id, None)
        }
        CollectionCommandType::RecordPatch => {
            let payload: RecordPatchPayload = parse_payload("record_patch", &input.payload)?;
            fetch_record_target(&state.db, input.object_id, payload.record_id).await?;
            (
                "flow.record.updated",
                payload.record_id.to_string(),
                payload.record_id,
                Some(json!({"record_id": payload.record_id})),
            )
        }
        CollectionCommandType::RecordArchive => {
            let payload: RecordIdPayload = parse_payload("record_archive", &input.payload)?;
            (
                "flow.record.archived",
                payload.record_id.to_string(),
                payload.record_id,
                Some(json!({"record_id": payload.record_id})),
            )
        }
        CollectionCommandType::RecordCreate
        | CollectionCommandType::RecordQuery
        | CollectionCommandType::CreateCollectionEmbed => return Ok(None),
    };
    if event.event_type != expected_type || event.aggregate_id != expected_aggregate {
        return Err(ApiError::idempotency_key_body_drift(
            "idempotency_key was already used for a different operation",
        ));
    }
    let row = repository::fetch_object_view(&state.db, response_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    let mut change = crate::flow::command::accepted_change_from_row(row, event.id);
    change.command_result = result;
    Ok(Some(change))
}

pub(super) async fn replay_embed(
    state: &AppState,
    workspace_id: Uuid,
    page_id: Uuid,
    page_document_id: Uuid,
    key: &str,
    body: &EmbedIdempotencyBody,
) -> Result<Option<AcceptedChange>, ApiError> {
    let Some(event) = repository::find_idempotent_event(&state.db, workspace_id, key).await? else {
        return Ok(None);
    };
    if event.event_type != "flow.content.accepted" || event.aggregate_id != page_document_id.to_string() {
        return Err(ApiError::idempotency_key_body_drift(
            "idempotency_key was already used for a different operation",
        ));
    }
    let stored_body: EmbedIdempotencyBody = serde_json::from_value(
        event
            .metadata
            .get("embed_idempotency_body")
            .cloned()
            .ok_or_else(|| ApiError::idempotency_key_body_drift("embed replay identity is missing"))?,
    )
    .map_err(|_| ApiError::internal())?;
    if stored_body != *body {
        return Err(ApiError::idempotency_key_body_drift(
            "idempotency_key was already used with a different embed request",
        ));
    }
    let result = event
        .metadata
        .get("command_result")
        .cloned()
        .ok_or_else(ApiError::internal)?;
    let row = repository::fetch_object_view(&state.db, page_id)
        .await?
        .ok_or_else(ApiError::internal)?;
    let mut change = crate::flow::command::accepted_change_from_row(row, event.id);
    change.command_result = Some(result.clone());
    let collection_id = result
        .get("collection_id")
        .and_then(Value::as_str)
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .ok_or_else(ApiError::internal)?;
    change.affected_object_ids = vec![page_id, collection_id];
    Ok(Some(change))
}
