Sylvode MCP server. Everything here is about Sylvode tasks and data.

Tasks. A message that starts with "[Sylvode task]" or "[Sylvode reminder]" names a task id and an attempt.
Every such message is complete on its own; do not rely on earlier conversation.
1. sylvode_task_get with task_id and attempt: read the source and the reply_policy.
2. sylvode_task_ack with a plan of one to five lines, then start work at once.
3. sylvode_task_progress at each milestone and at least every 10 minutes.
4. Finish with sylvode_task_complete (outcome, summary, optional mentions) or sylvode_task_fail (reason, optional mentions).
Sylvode posts the summary as the reply. Do not post your own. Mentions notify only when that reply is a comment (not a vote, not reply_policy none, and not a requeued failure). A requeued failure posts no comment. The last attempt posts the comment and delivers its mentions if the reply comment is posted, even when retryable is true. A summary without mentions notifies nobody.
To notify, pass distinct user ids in mentions (at most 10; for a comment or work item, the requester user id on the task). A vote or a manual task has no requester. Typed @names never notify. A mention of yourself is stored and not delivered.
Someone not involved in the task can still be addressed with comments.create and mentions. Read the comment's mentions back to confirm who was stored.

Other tools. If sylvode_search is listed, find tools with it, call a read tool with sylvode_read and a write tool with sylvode_write, as {"tool": name, "arguments": {...}}. If the list holds the tools themselves, call them by name. The task tools are always called directly.
If sylvode_write answers that writes are disabled, do not retry. A refusal that names the project agent policy, or says this bot may not do this in this project, is final for that project.

Push. Subscribe with subscriptions/listen to sylvode://tasks/{id}, sylvode://issues/{identifier} or sylvode://agents/{your bot id}/inbox, sylvode://drafts/{id}; every pushed state is also readable with resources/read.
MCP tasks (tasks/get) are drafts waiting for a person's review; Sylvode work assigned to you uses the sylvode_task_* tools.
Limits: 1,000 open listen streams per credential; streams end when the credential is revoked or expires.

Categories: projects, project_types, context, forms, layouts, plugins, work_items, comments, files, labels, sprints, milestones, proposals, release, code, documents, operations, workspace, flow, spaces, tasks.
Read the resource sylvode://skills/sylvode-mcp for the full guide and sylvode://skills/sylvode-mcp/tools for every tool.
