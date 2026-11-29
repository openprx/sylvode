//! Project cycle rows follow tool policy and precede item rows.
use super::{Before, C, D, Locks, P, ProjMode, sql};
use crate::error::ApiError;
use sea_orm::ConnectionTrait;
use uuid::Uuid;

pub struct SprintRows;
impl Before<D> for SprintRows {}

impl<L: Before<P>> Locks<L> {
    pub(crate) async fn cycle_policy(self, project: Uuid, tool: Option<&[&str]>) -> Result<Locks<C>, ApiError> {
        let Some(capabilities) = tool else {
            return Ok(self.next());
        };
        let locks = self.projects(&[project], ProjMode::Share).await?;
        locks
            .tx
            .query_one(sql(
                "SELECT t.key FROM project_types t JOIN projects p ON t.key=coalesce(p.type_key,'code_project')
            WHERE p.id=$1 AND t.enabled_capabilities ?| $2 FOR SHARE OF t",
                vec![
                    project.into(),
                    capabilities.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>().into(),
                ],
            ))
            .await?
            .ok_or_else(|| ApiError::forbidden("sprint items unavailable"))?;
        Ok(locks.next())
    }
}

impl Locks<C> {
    pub(crate) async fn sprint_rows(self, project: Uuid, ids: &[Uuid]) -> Result<Locks<SprintRows>, ApiError> {
        if ids.is_empty() {
            return Ok(self.next());
        }
        let mut ids = ids.to_vec();
        ids.sort_unstable();
        ids.dedup();
        let count = ids.len();
        let rows = self
            .tx
            .query_all(sql(
                "SELECT id FROM sprints WHERE project_id=$1 AND id=ANY($2) ORDER BY id FOR UPDATE",
                vec![project.into(), ids.into()],
            ))
            .await?;
        if rows.len() != count {
            return Err(ApiError::forbidden("sprint items unavailable"));
        }
        Ok(self.next())
    }
}
impl Locks<SprintRows> {
    pub(crate) async fn cycle_items(self, project: Uuid, ids: &[Uuid]) -> Result<Locks<D>, ApiError> {
        let data = self.next::<D>();
        if ids.is_empty() {
            return Ok(data);
        }
        data.work_items(&[project], ids).await
    }
}
