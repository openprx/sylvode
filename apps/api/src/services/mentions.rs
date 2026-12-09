//! Mentions in comments: resolving them from the text, storing them, and showing people.
//!
//! A mention is a person picked explicitly (an id the client sends) or typed as `@Name`. Typed
//! names are matched against the names of the people who can be mentioned, longest name first,
//! case-insensitively and exactly; a name shared by two people is not resolved, the client has to
//! pick one. A mention is stored as `{id, label}` where the label is the name it was resolved
//! from. Readers show the person's current name and use the label only for someone who has left.
//!
//! No answer, notification, e-mail text or webhook field meant for display ever carries an id as
//! text: [`Person::name`] is `None` when there is no name, and the client words that case itself.

// The maps are small, built and read inside this API, and never cross a hasher boundary.
#![allow(clippy::implicit_hasher)]

use std::collections::{HashMap, HashSet};

use sea_orm::{ConnectionTrait, DbBackend, FromQueryResult, Statement};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::{
    error::ApiError,
    forms::permissions::{
        normalize_permission_subject_id, permission_policy_allows, permission_policy_record_scope, role_is_form_admin,
        stored_policy,
    },
    middleware::{
        bot_auth::{BotPermission, bot_permissions_allow, bot_role_from_permissions, effective_bot_permissions},
        scoped_bot::{self, BotAccess, Level, Secondary},
    },
};

/// One refusal for an id that cannot read the item. Unknown, unreadable and disabled are the same
/// answer, so the text is not an oracle.
pub const MENTION_REFUSED: &str = "a mention is not allowed";

/// Most mentions one comment can store (also enforced by the `mentions` column).
pub const MENTION_CAP: usize = 20;

/// A person who can be mentioned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Member {
    pub id: Uuid,
    pub name: String,
}

/// A stored mention.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Mention {
    pub id: Uuid,
    #[serde(default)]
    pub label: String,
}

/// Whether a person can still be reached in the place the answer is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonState {
    Active,
    Removed,
}

/// A person as shown next to a comment or an activity entry.
///
/// `name` is the current name of an active person; for a person who has left it is the last known
/// name (the stored label) or `None`. It is never an id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Person {
    pub id: Uuid,
    pub name: Option<String>,
    pub is_bot: bool,
    pub state: PersonState,
}

/// A person named by a comment mention, with the label stored at mention time.
///
/// A client highlights `@label` as well as `@name`, so a mention still shows after a rename.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionedPerson {
    #[serde(flatten)]
    pub person: Person,
    pub label: String,
}

/// Which people count as active, and whose name may be read.
#[derive(Debug, Clone, Copy)]
pub enum Audience {
    /// Active means a member of the workspace. `hide_left_names` keeps the name of a person who is
    /// not a member from a connected application.
    Workspace { id: Uuid, hide_left_names: bool },
    /// No workspace to judge by (a personal Flow page, or a Flow page with guests): active means an
    /// enabled account.
    Anyone,
}

impl Audience {
    /// The audience of a workspace for the request being served.
    pub fn of_workspace(id: Uuid) -> Self {
        Self::Workspace {
            id,
            hide_left_names: crate::oauth::delegated::current().is_some(),
        }
    }
}

/// Resolves the mentions of a comment.
///
/// `explicit` are ids the client picked; those that are not in `members` are dropped. Typed
/// `@Name` tokens of `body` are added. The result has no duplicates, explicit ones first.
///
/// # Errors
/// More than [`MENTION_CAP`] people.
pub fn resolve(body: &str, explicit: &[Uuid], members: &[Member]) -> Result<Vec<Mention>, ApiError> {
    let by_id: HashMap<Uuid, &Member> = members.iter().map(|member| (member.id, member)).collect();
    let mut found: Vec<Mention> = Vec::new();
    let picked = explicit.iter().filter_map(|id| by_id.get(id).copied());
    for member in picked.chain(typed_names(body, members)) {
        if !found.iter().any(|mention| mention.id == member.id) {
            found.push(Mention {
                id: member.id,
                label: member.name.trim().to_string(),
            });
        }
    }
    if found.len() > MENTION_CAP {
        return Err(ApiError::BadRequest(
            "a comment can mention at most 20 people".to_string(),
        ));
    }
    Ok(found)
}

/// The people named by `@Name` tokens in `body`.
fn typed_names<'a>(body: &str, members: &'a [Member]) -> Vec<&'a Member> {
    if !body.contains('@') {
        return Vec::new();
    }
    // Lower-cased name -> the distinct people who carry it.
    let mut groups: HashMap<Vec<char>, Vec<&Member>> = HashMap::new();
    for member in members {
        let name: Vec<char> = member.name.trim().chars().flat_map(char::to_lowercase).collect();
        if name.is_empty() {
            continue;
        }
        let group = groups.entry(name).or_default();
        if !group.iter().any(|other| other.id == member.id) {
            group.push(member);
        }
    }
    let mut names: Vec<(&Vec<char>, &Vec<&Member>)> = groups.iter().collect();
    names.sort_by(|a, b| b.0.len().cmp(&a.0.len()).then_with(|| a.0.cmp(b.0)));

    let chars: Vec<char> = body.chars().collect();
    let in_code = markdown_code_mask(&chars);
    let mut found = Vec::new();
    let mut at = 0;
    while at < chars.len() {
        if in_code.get(at).copied().unwrap_or(false) {
            at += 1;
            continue;
        }
        let starts_token = chars.get(at) == Some(&'@')
            && (at == 0 || chars.get(at - 1).is_none_or(|before| !before.is_alphanumeric()));
        if !starts_token {
            at += 1;
            continue;
        }
        let hit = names.iter().find_map(|(name, group)| {
            let used = match_len(&chars, at + 1, name)?;
            let end = at + 1 + used;
            if in_code.get(at..end).is_some_and(|slice| slice.iter().any(|&flag| flag)) {
                return None;
            }
            let ascii_word = |c: &char| c.is_ascii_alphanumeric() || *c == '_';
            // A name that ends like a word must not run on into a longer word.
            let runs_on = name.last().is_some_and(ascii_word) && chars.get(end).is_some_and(ascii_word);
            (!runs_on).then_some((used, group))
        });
        match hit {
            Some((used, group)) => {
                // A shared name is consumed but names nobody: the client has to pick.
                if let [only] = group.as_slice() {
                    found.push(*only);
                }
                at += 1 + used;
            }
            None => at += 1,
        }
    }
    found
}

/// Marks character positions inside Markdown fenced code blocks (`` ``` `` / `~~~`) and inline
/// backtick code spans so `@Name` references in quoted code or logs do not trigger mentions.
fn markdown_code_mask(chars: &[char]) -> Vec<bool> {
    let len = chars.len();
    let mut mask = vec![false; len];
    let mut i = 0;

    while i < len {
        let at_line_start = i == 0 || chars.get(i.wrapping_sub(1)) == Some(&'\n');
        if at_line_start && let Some((fence_char, fence_len, line_end)) = opening_fence(chars, i) {
            // Mark the opening fence line through either the matching closing fence line or EOF.
            let mut pos = line_end;
            let mut block_end = len;
            while pos < len {
                let next_nl = chars
                    .get(pos..)
                    .and_then(|rest| rest.iter().position(|&c| c == '\n'))
                    .map_or(len, |off| pos + off + 1);
                if is_closing_fence(chars, pos, next_nl, fence_char, fence_len) {
                    block_end = next_nl;
                    break;
                }
                pos = next_nl;
            }
            if let Some(slice) = mask.get_mut(i..block_end) {
                slice.fill(true);
            }
            i = block_end;
            continue;
        }

        if chars.get(i) == Some(&'`') {
            let tick_end = count_run(chars, i, '`');
            let tick_len = tick_end - i;
            if let Some(close_end) = find_closing_backticks(chars, tick_end, tick_len) {
                if let Some(slice) = mask.get_mut(i..close_end) {
                    slice.fill(true);
                }
                i = close_end;
            } else {
                // Unclosed backtick run: treat as literal text so it never swallows later mentions.
                i = tick_end;
            }
            continue;
        }

        i += 1;
    }

    mask
}

fn count_run(chars: &[char], start: usize, target: char) -> usize {
    let mut end = start;
    while chars.get(end) == Some(&target) {
        end += 1;
    }
    end
}

fn opening_fence(chars: &[char], line_start: usize) -> Option<(char, usize, usize)> {
    let mut p = line_start;
    let mut spaces = 0;
    while spaces < 3 && chars.get(p) == Some(&' ') {
        p += 1;
        spaces += 1;
    }
    let fence_char = *chars.get(p)?;
    if fence_char != '`' && fence_char != '~' {
        return None;
    }
    let fence_end = count_run(chars, p, fence_char);
    let fence_len = fence_end - p;
    if fence_len < 3 {
        return None;
    }
    let line_end = chars
        .get(fence_end..)
        .and_then(|rest| rest.iter().position(|&c| c == '\n'))
        .map_or(chars.len(), |off| fence_end + off + 1);
    // CommonMark: backtick fence info strings cannot contain backticks.
    if fence_char == '`' && chars.get(fence_end..line_end).is_some_and(|s| s.contains(&'`')) {
        return None;
    }
    Some((fence_char, fence_len, line_end))
}

fn is_closing_fence(chars: &[char], line_start: usize, line_end: usize, fence_char: char, min_len: usize) -> bool {
    let mut p = line_start;
    let mut spaces = 0;
    while spaces < 3 && p < line_end && chars.get(p) == Some(&' ') {
        p += 1;
        spaces += 1;
    }
    let fence_end = count_run(chars, p, fence_char).min(line_end);
    if fence_end - p < min_len {
        return false;
    }
    chars
        .get(fence_end..line_end)
        .is_some_and(|rest| rest.iter().all(|&c| c == ' ' || c == '\t' || c == '\r' || c == '\n'))
}

fn find_closing_backticks(chars: &[char], from: usize, exact_len: usize) -> Option<usize> {
    let mut p = from;
    while let Some(&ch) = chars.get(p) {
        if ch == '`' {
            let end = count_run(chars, p, '`');
            if end - p == exact_len {
                return Some(end);
            }
            p = end;
        } else {
            p += 1;
        }
    }
    None
}

/// How many characters of `chars` from `start` spell `name` (already lower-case), ignoring case.
fn match_len(chars: &[char], start: usize, name: &[char]) -> Option<usize> {
    let mut matched = 0;
    let mut used = 0;
    while matched < name.len() {
        let current = chars.get(start + used)?;
        for lower in current.to_lowercase() {
            if name.get(matched) != Some(&lower) {
                return None;
            }
            matched += 1;
        }
        used += 1;
    }
    Some(used)
}

#[derive(FromQueryResult)]
struct MemberRow {
    id: Uuid,
    name: String,
}

/// Everyone who belongs to a workspace, humans and bots.
///
/// # Errors
/// A database failure.
pub async fn workspace_members<C: ConnectionTrait>(db: &C, workspace_id: Uuid) -> Result<Vec<Member>, ApiError> {
    let rows = MemberRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT u.id, COALESCE(u.name, '') AS name \
         FROM workspace_members wm JOIN users u ON u.id = wm.user_id \
         WHERE wm.workspace_id = $1 ORDER BY u.id",
        vec![workspace_id.into()],
    ))
    .all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Member {
            id: row.id,
            name: row.name,
        })
        .collect())
}

/// What opening an item checks. A work item is its project. A form or a record adds that form's
/// view and record rules on top of the same project read.
#[derive(Debug, Clone, Copy)]
pub enum ReadableItem {
    Project { workspace_id: Uuid, project_id: Uuid },
    Form(Uuid),
    FormRecord(Uuid),
}

struct Gate {
    workspace_id: Uuid,
    project_id: Uuid,
    form: Option<FormGate>,
}

enum FormGate {
    Form { form_id: Uuid },
    Record { form_id: Uuid, owner_user: Option<Uuid> },
}

#[derive(FromQueryResult)]
struct ProjectGate {
    workspace_id: Uuid,
    project_id: Uuid,
}

#[derive(FromQueryResult)]
struct RecordGate {
    workspace_id: Uuid,
    project_id: Uuid,
    form_id: Uuid,
    owner_user: Option<Uuid>,
}

#[derive(FromQueryResult)]
struct Candidate {
    id: Uuid,
    name: String,
    entity_type: String,
    role: String,
    bot_workspace: Option<Uuid>,
    bot_current: bool,
    project_scope: Option<String>,
    default_project_level: Option<String>,
    permissions: Option<Value>,
    runner: bool,
}

const CANDIDATE_SQL: &str = "SELECT u.id, COALESCE(u.name, '') AS name, u.entity_type, wm.role, \
     b.workspace_id AS bot_workspace, \
     COALESCE(b.id IS NOT NULL AND b.is_active AND (b.expires_at IS NULL OR b.expires_at > now()), false) AS bot_current, \
     b.project_scope, b.default_project_level, b.permissions, \
     EXISTS (SELECT 1 FROM bot_runners r WHERE r.bot_id = u.id) AS runner \
     FROM workspace_members wm \
     JOIN users u ON u.id = wm.user_id AND u.is_active \
     LEFT JOIN workspace_bots b ON b.id = u.id \
     WHERE wm.workspace_id = $1";

/// Whether `user_id` can read `item` now.
///
/// The account is active, the person still has a seat in the item's workspace, and the read rule
/// of the item passes. A person reads a project by that seat. A bot also needs a current
/// credential for that same workspace (a seat in some other workspace does not count), an effective
/// Read permission, and project read there. A form or a record then applies that form's view rule
/// and, for a record, its record scope. A missing item, a disabled account and a failed rule are
/// all `false`.
///
/// # Errors
/// A database failure.
pub async fn can_read_item_now(db: &impl ConnectionTrait, user_id: Uuid, item: ReadableItem) -> Result<bool, ApiError> {
    let Some(gate) = gate_of(db, item).await? else {
        return Ok(false);
    };
    let found = readers(db, &gate, Some(&[user_id])).await?;
    Ok(found.iter().any(|member| member.id == user_id))
}

async fn gate_of(db: &impl ConnectionTrait, item: ReadableItem) -> Result<Option<Gate>, ApiError> {
    match item {
        ReadableItem::Project {
            workspace_id,
            project_id,
        } => {
            let row = ProjectGate::find_by_statement(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT workspace_id, id AS project_id FROM projects WHERE id = $1 AND workspace_id = $2",
                vec![project_id.into(), workspace_id.into()],
            ))
            .one(db)
            .await?;
            Ok(row.map(|row| Gate {
                workspace_id: row.workspace_id,
                project_id: row.project_id,
                form: None,
            }))
        }
        ReadableItem::Form(form_id) => {
            let row = ProjectGate::find_by_statement(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT workspace_id, project_id FROM project_forms WHERE id = $1",
                vec![form_id.into()],
            ))
            .one(db)
            .await?;
            Ok(row.map(|row| Gate {
                workspace_id: row.workspace_id,
                project_id: row.project_id,
                form: Some(FormGate::Form { form_id }),
            }))
        }
        ReadableItem::FormRecord(record_id) => {
            let row = RecordGate::find_by_statement(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT f.workspace_id, f.project_id, f.id AS form_id, \
                 CASE WHEN r.owner_principal->>'kind' = 'user' THEN (r.owner_principal->>'id')::uuid END AS owner_user \
                 FROM form_records r JOIN project_forms f ON f.id = r.form_id WHERE r.id = $1",
                vec![record_id.into()],
            ))
            .one(db)
            .await?;
            Ok(row.map(|row| Gate {
                workspace_id: row.workspace_id,
                project_id: row.project_id,
                form: Some(FormGate::Record {
                    form_id: row.form_id,
                    owner_user: row.owner_user,
                }),
            }))
        }
    }
}

async fn load_candidates(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    ids: Option<&[Uuid]>,
) -> Result<Vec<Candidate>, ApiError> {
    if ids.is_some_and(<[Uuid]>::is_empty) {
        return Ok(Vec::new());
    }
    let (sql, values) = ids.map_or_else(
        || (format!("{CANDIDATE_SQL} ORDER BY u.id"), vec![workspace_id.into()]),
        |ids| {
            (
                format!("{CANDIDATE_SQL} AND u.id = ANY($2) ORDER BY u.id"),
                vec![workspace_id.into(), ids.to_vec().into()],
            )
        },
    );
    Ok(
        Candidate::find_by_statement(Statement::from_sql_and_values(DbBackend::Postgres, sql, values))
            .all(db)
            .await?,
    )
}

async fn readers(db: &impl ConnectionTrait, gate: &Gate, ids: Option<&[Uuid]>) -> Result<Vec<Member>, ApiError> {
    let candidates = load_candidates(db, gate.workspace_id, ids).await?;
    let selected: Vec<&Candidate> = ids.map_or_else(
        || candidates.iter().collect(),
        |ids| {
            ids.iter()
                .filter_map(|id| candidates.iter().find(|candidate| candidate.id == *id))
                .collect()
        },
    );
    let mut allowed = Vec::new();
    for candidate in selected {
        if allows(db, gate, candidate).await? {
            allowed.push(Member {
                id: candidate.id,
                name: candidate.name.clone(),
            });
        }
    }
    Ok(allowed)
}

async fn allows(db: &impl ConnectionTrait, gate: &Gate, candidate: &Candidate) -> Result<bool, ApiError> {
    if !reads_project(db, candidate, gate.workspace_id, gate.project_id).await? {
        return Ok(false);
    }
    match &gate.form {
        Some(form) => form_allows(db, candidate, form).await,
        None => Ok(true),
    }
}

/// A person with a seat reads the project. A bot reads it only with a current credential for this
/// workspace, an effective Read permission, and the project's read rule. The Read check runs
/// before a workspace-wide credential is accepted. `ensure_bot_level` grants a workspace-wide
/// credential before it compares workspaces, so that comparison is made here first.
async fn reads_project(
    db: &impl ConnectionTrait,
    candidate: &Candidate,
    workspace_id: Uuid,
    project_id: Uuid,
) -> Result<bool, ApiError> {
    if candidate.entity_type != "bot" {
        return Ok(true);
    }
    if !candidate.bot_current || candidate.bot_workspace != Some(workspace_id) {
        return Ok(false);
    }
    if !bot_permissions_allow(&effective_permissions(candidate), BotPermission::Read) {
        return Ok(false);
    }
    let Some(scope) = candidate.project_scope.as_deref() else {
        return Ok(false);
    };
    let default = candidate.default_project_level.as_deref().unwrap_or("none");
    if BotAccess::from_row(candidate.runner, scope, default) == BotAccess::Workspace {
        return Ok(true);
    }
    match scoped_bot::ensure_bot_level(db, Some(candidate.id), Secondary::Project(project_id), Level::Read).await {
        Ok(()) => Ok(true),
        Err(ApiError::Forbidden(_)) => Ok(false),
        Err(error) => Err(error),
    }
}

/// The token permissions this bot acts with. The same list decides Read in [`reads_project`] and
/// the role in [`reader_role`].
fn effective_permissions(candidate: &Candidate) -> Vec<String> {
    let empty = Value::Array(Vec::new());
    let stored = candidate.permissions.as_ref().unwrap_or(&empty);
    let scope = candidate.project_scope.as_deref().unwrap_or("workspace");
    let default = candidate.default_project_level.as_deref().unwrap_or("none");
    effective_bot_permissions(stored, candidate.runner, scope, default)
}

fn reader_role(candidate: &Candidate) -> String {
    if candidate.entity_type != "bot" {
        return candidate.role.clone();
    }
    bot_role_from_permissions(&effective_permissions(candidate))
}

async fn form_allows(db: &impl ConnectionTrait, candidate: &Candidate, form: &FormGate) -> Result<bool, ApiError> {
    let role = reader_role(candidate);
    if role_is_form_admin(&role) {
        return Ok(true);
    }
    let Ok(subject) = normalize_permission_subject_id(&role) else {
        return Ok(false);
    };
    let form_id = match form {
        FormGate::Form { form_id } | FormGate::Record { form_id, .. } => *form_id,
    };
    let Some(policy) = stored_policy(db, form_id, &subject).await? else {
        return Ok(true);
    };
    if !permission_policy_allows(&policy, "form.view") {
        return Ok(false);
    }
    if let FormGate::Record { owner_user, .. } = form
        && permission_policy_record_scope(&policy) == "owned"
        && *owner_user != Some(candidate.id)
    {
        return Ok(false);
    }
    Ok(true)
}

/// Members of `workspace_id` among `ids` who can read that project's item now, in the order of `ids`.
///
/// An id that fails [`can_read_item_now`] is omitted. Callers that must not say which id failed
/// compare this with the request.
///
/// # Errors
/// A database failure.
pub async fn who_may_read_item(
    db: &impl ConnectionTrait,
    workspace_id: Uuid,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<Vec<Member>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let Some(gate) = gate_of(
        db,
        ReadableItem::Project {
            workspace_id,
            project_id,
        },
    )
    .await?
    else {
        return Ok(Vec::new());
    };
    readers(db, &gate, Some(ids)).await
}

/// The accounts behind `ids` that exist, by id, for a caller that picks people outside a
/// workspace roster.
///
/// # Errors
/// A database failure.
pub async fn existing_users<C: ConnectionTrait>(db: &C, ids: &[Uuid]) -> Result<Vec<Member>, ApiError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let rows = MemberRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, COALESCE(name, '') AS name FROM users WHERE id = ANY($1) ORDER BY id",
        vec![ids.to_vec().into()],
    ))
    .all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| Member {
            id: row.id,
            name: row.name,
        })
        .collect())
}

/// The name that goes after `mentioned_by:` in a notification: the actor's name without control
/// characters, at most 80 characters, empty when there is none (the reader words that case).
///
/// # Errors
/// A database failure.
pub async fn actor_display_name<C: ConnectionTrait>(db: &C, actor_id: Uuid) -> Result<String, ApiError> {
    let name = MemberRow::find_by_statement(Statement::from_sql_and_values(
        DbBackend::Postgres,
        "SELECT id, COALESCE(name, '') AS name FROM users WHERE id = $1",
        vec![actor_id.into()],
    ))
    .one(db)
    .await?
    .map(|row| row.name)
    .unwrap_or_default();
    Ok(name
        .chars()
        .filter(|ch| !ch.is_control())
        .take(80)
        .collect::<String>()
        .trim()
        .to_string())
}

/// The `content` of a mention notification.
#[must_use]
pub fn notification_content(actor_name: &str) -> String {
    format!("mentioned_by:{actor_name}")
}

/// The stored form of mentions, for the `mentions` column.
#[must_use]
pub fn to_json(mentions: &[Mention]) -> Value {
    json!(
        mentions
            .iter()
            .map(|mention| json!({"id": mention.id, "label": mention.label}))
            .collect::<Vec<_>>()
    )
}

/// Reads a stored `mentions` value; entries that are not `{id, label}` are ignored.
#[must_use]
pub fn from_json(value: &Value) -> Vec<Mention> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|item| serde_json::from_value::<Mention>(item.clone()).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// The ids of `mentions`.
#[must_use]
pub fn ids(mentions: &[Mention]) -> Vec<Uuid> {
    mentions.iter().map(|mention| mention.id).collect()
}

#[derive(FromQueryResult)]
struct PersonRow {
    id: Uuid,
    name: Option<String>,
    entity_type: String,
    is_active: bool,
    member: bool,
}

/// Shows people. `hints` are the stored labels, used for a person who has left.
///
/// An id that has no account at all still gets an entry (`state: removed`, the hint as name), so
/// every id asked for is in the answer.
///
/// # Errors
/// A database failure.
pub async fn people<C: ConnectionTrait>(
    db: &C,
    audience: Audience,
    ids: &[Uuid],
    hints: &HashMap<Uuid, String>,
) -> Result<HashMap<Uuid, Person>, ApiError> {
    let wanted: Vec<Uuid> = ids.iter().copied().collect::<HashSet<_>>().into_iter().collect();
    let mut shown: HashMap<Uuid, Person> = HashMap::new();
    if !wanted.is_empty() {
        let workspace = match audience {
            Audience::Workspace { id, .. } => Some(id),
            Audience::Anyone => None,
        };
        let rows = PersonRow::find_by_statement(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT u.id, u.name, u.entity_type, u.is_active, (m.user_id IS NOT NULL) AS member \
             FROM users u \
             LEFT JOIN workspace_members m ON m.workspace_id = $2 AND m.user_id = u.id \
             WHERE u.id = ANY($1)",
            vec![wanted.clone().into(), workspace.into()],
        ))
        .all(db)
        .await?;
        for row in rows {
            let active = match audience {
                Audience::Workspace { .. } => row.member,
                Audience::Anyone => row.is_active,
            };
            let may_read_name = active
                || !matches!(
                    audience,
                    Audience::Workspace {
                        hide_left_names: true,
                        ..
                    }
                );
            let current = row.name.filter(|name| !name.trim().is_empty());
            let readable = if may_read_name { current } else { None };
            let name = readable.or_else(|| non_blank(hints.get(&row.id)));
            shown.insert(
                row.id,
                Person {
                    id: row.id,
                    name,
                    is_bot: row.entity_type == "bot",
                    state: if active {
                        PersonState::Active
                    } else {
                        PersonState::Removed
                    },
                },
            );
        }
    }
    for id in wanted {
        shown.entry(id).or_insert_with(|| Person {
            id,
            name: non_blank(hints.get(&id)),
            is_bot: false,
            state: PersonState::Removed,
        });
    }
    Ok(shown)
}

fn non_blank(label: Option<&String>) -> Option<String> {
    label.filter(|label| !label.trim().is_empty()).cloned()
}

/// Shows the stored `mentions` with the current state of each person, in stored order.
pub fn mention_people(mentions: &[Mention], shown: &HashMap<Uuid, Person>) -> Vec<MentionedPerson> {
    mentions
        .iter()
        .map(|mention| MentionedPerson {
            person: shown.get(&mention.id).cloned().unwrap_or_else(|| Person {
                id: mention.id,
                name: non_blank(Some(&mention.label)),
                is_bot: false,
                state: PersonState::Removed,
            }),
            label: mention.label.clone(),
        })
        .collect()
}

/// Labels of stored mentions by id, the hints [`people`] wants.
#[must_use]
pub fn hints<'a>(stored: impl IntoIterator<Item = &'a Mention>) -> HashMap<Uuid, String> {
    stored
        .into_iter()
        .map(|mention| (mention.id, mention.label.clone()))
        .collect()
}

/// `{id, name}` pairs for a webhook: the current name, else the stored label (`hints`), else
/// null; never an id.
///
/// # Errors
/// A database failure.
pub async fn webhook_pairs<C: ConnectionTrait>(
    db: &C,
    workspace_id: Uuid,
    ids: &[Uuid],
    hints: &HashMap<Uuid, String>,
) -> Result<Vec<Value>, ApiError> {
    let shown = people(
        db,
        Audience::Workspace {
            id: workspace_id,
            hide_left_names: false,
        },
        ids,
        hints,
    )
    .await?;
    Ok(ids
        .iter()
        .filter_map(|id| shown.get(id))
        .map(|person| json!({"id": person.id, "name": person.name}))
        .collect())
}

/// Resolves the mentions of a work item or proposal comment against the people of a workspace.
/// The roster is read only when there is something to resolve.
///
/// # Errors
/// More than [`MENTION_CAP`] people, or a database failure.
pub async fn resolve_in_workspace<C: ConnectionTrait>(
    db: &C,
    workspace_id: Uuid,
    body: &str,
    explicit: &[Uuid],
) -> Result<Vec<Mention>, ApiError> {
    if explicit.is_empty() && !body.contains('@') {
        return Ok(Vec::new());
    }
    let members = workspace_members(db, workspace_id).await?;
    resolve(body, explicit, &members)
}

/// Everything about the people a list of comments shows: authors and mentioned people.
///
/// # Errors
/// A database failure.
pub async fn people_of_comments<C: ConnectionTrait>(
    db: &C,
    audience: Audience,
    authors: impl IntoIterator<Item = Uuid>,
    stored: &[&[Mention]],
) -> Result<HashMap<Uuid, Person>, ApiError> {
    let mut wanted: Vec<Uuid> = authors.into_iter().collect();
    wanted.extend(stored.iter().flat_map(|list| list.iter().map(|mention| mention.id)));
    let labels = hints(stored.iter().flat_map(|list| list.iter()));
    people(db, audience, &wanted, &labels).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn member(name: &str) -> Member {
        Member {
            id: Uuid::new_v4(),
            name: name.to_string(),
        }
    }

    fn labels(found: &[Mention]) -> Vec<&str> {
        found.iter().map(|mention| mention.label.as_str()).collect()
    }

    #[test]
    fn a_typed_name_is_a_mention_whatever_its_case() {
        let members = [member("Ada Lovelace"), member("bob")];
        let found = resolve("hi @ada lovelace and @BOB!", &[], &members).expect("resolves");
        assert_eq!(labels(&found), ["Ada Lovelace", "bob"]);
    }

    #[test]
    fn the_longest_name_wins() {
        let members = [member("Ann"), member("Ann Lee")];
        let found = resolve("@Ann Lee please, and @Ann", &[], &members).expect("resolves");
        assert_eq!(labels(&found), ["Ann Lee", "Ann"]);
    }

    #[test]
    fn a_shared_name_is_not_resolved() {
        let members = [member("Sam"), member("sam"), member("Ann")];
        let found = resolve("@Sam and @Ann", &[], &members).expect("resolves");
        assert_eq!(labels(&found), ["Ann"]);
    }

    #[test]
    fn an_explicit_pick_settles_a_shared_name() {
        let members = [member("Sam"), member("Sam")];
        let picked = members[1].id;
        let found = resolve("@Sam", &[picked], &members).expect("resolves");
        assert_eq!(ids(&found), vec![picked]);
    }

    #[test]
    fn an_address_or_a_longer_word_is_not_a_mention() {
        let members = [member("bob"), member("Ann")];
        let found = resolve("mail a@bob.com or @bobby or @Annex", &[], &members).expect("resolves");
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn explicit_ids_outside_the_roster_are_dropped_and_duplicates_collapse() {
        let members = [member("bob")];
        let found = resolve("@bob", &[members[0].id, members[0].id, Uuid::new_v4()], &members).expect("resolves");
        assert_eq!(ids(&found), vec![members[0].id]);
    }

    #[test]
    fn a_name_in_chinese_needs_no_space_after_it() {
        let members = [member("张三")];
        let found = resolve("@张三请看", &[], &members).expect("resolves");
        assert_eq!(labels(&found), ["张三"]);
    }

    #[test]
    fn more_than_twenty_people_are_refused() {
        let members: Vec<Member> = (0..21).map(|n| member(&format!("user{n:02}x"))).collect();
        let body = members.iter().fold(String::new(), |body, m| body + "@" + &m.name + " ");
        assert!(resolve(&body, &[], &members).is_err());
    }

    #[test]
    fn stored_mentions_round_trip() {
        let stored = vec![Mention {
            id: Uuid::new_v4(),
            label: "Ada".to_string(),
        }];
        assert_eq!(from_json(&to_json(&stored)), stored);
        assert!(from_json(&json!(["not-an-object", 3])).is_empty());
    }

    #[test]
    fn inline_backticks_and_fenced_code_blocks_do_not_trigger_mentions() {
        let members = [member("rf-core-agent"), member("rf-gui-agent"), member("prx-agent")];
        let body = "\
Status: `@rf-core-agent` and ``see @rf-gui-agent here`` are only quoted.\n\
```bash\n\
echo @rf-core-agent @rf-gui-agent\n\
```\n\
~~~text\n\
@rf-core-agent\n\
~~~\n\
Real ping: @prx-agent please verify.";
        let found = resolve(body, &[], &members).expect("resolves");
        assert_eq!(labels(&found), ["prx-agent"]);
    }

    #[test]
    fn unclosed_backtick_does_not_swallow_following_mentions() {
        let members = [member("prx-agent")];
        let found = resolve("note with stray ` backtick and @prx-agent", &[], &members).expect("resolves");
        assert_eq!(labels(&found), ["prx-agent"]);
    }

    #[test]
    fn explicit_mentions_still_resolve_when_name_is_only_in_backticks() {
        let members = [member("rf-gui-agent")];
        let found = resolve("quoted `@rf-gui-agent`", &[members[0].id], &members).expect("resolves");
        assert_eq!(ids(&found), vec![members[0].id]);
    }
}
