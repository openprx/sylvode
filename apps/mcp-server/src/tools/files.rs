use crate::client::SylvodeClient;
use crate::protocol::{CallToolResult, ToolDefinition};
use api::routes::upload::MAX_UPLOAD_BYTES;
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub fn upload_file_tool() -> ToolDefinition {
    ToolDefinition {
        annotations: None,
        name: "files.upload".to_owned(),
        description: format!(
            "Upload with one tool call plus one curl PUT. Maximum {} MiB. Get size_bytes with `wc -c < file`. Replace <LOCAL_PATH> in the returned curl line with your shell-quoted path. The slot is single-use and lasts 15 minutes. PNG, JPG/JPEG, GIF, WebP, MP4 and WebM preview inline. MOV, AVI, ZIP, GZ, TAR.GZ, LOG, TXT, CAST, PDF, JSON, CSV and XML download as attachments. After PUT, pass file_id in comments.create.attachments.",
            MAX_UPLOAD_BYTES / (1024 * 1024)
        ),
        input_schema: json!({
            "type":"object","additionalProperties":false,
            "properties":{
                "project_id":{"type":"string","format":"uuid"},
                "filename":{"type":"string","minLength":1,"maxLength":200},
                "size_bytes":{"type":"integer","minimum":1,"maximum":MAX_UPLOAD_BYTES}
            },
            "required":["project_id","filename","size_bytes"]
        }),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UploadFileInput {
    project_id: Uuid,
    filename: String,
    size_bytes: u64,
}

pub async fn upload_file(client: &SylvodeClient, args: Value) -> CallToolResult {
    let input: UploadFileInput = match serde_json::from_value(args) {
        Ok(input) => input,
        Err(e) => return CallToolResult::error(format!("Invalid input: {e}")),
    };
    match client
        .create_upload_slot(input.project_id, &input.filename, input.size_bytes)
        .await
    {
        Ok(slot) => CallToolResult::success(slot.to_string()),
        Err(error) => CallToolResult::error(error),
    }
}
