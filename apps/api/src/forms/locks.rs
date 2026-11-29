//! The Forms suffix of the global workspace, actor, configuration, relation, form and data lock order.
use crate::error::ApiError;
use sea_orm::{ConnectionTrait, DatabaseTransaction, DbBackend, Statement};
use std::marker::PhantomData;
use uuid::Uuid;

pub struct Relation;
pub struct Form;
pub struct LockGuard<'a, L> {
    tx: &'a DatabaseTransaction,
    level: PhantomData<L>,
}

impl<'a> LockGuard<'a, Relation> {
    /// Call after the workspace/actor guard and any installation, project and binding checks.
    pub async fn projects(tx: &'a DatabaseTransaction, projects: &[Uuid]) -> Result<Self, ApiError> {
        let mut ids = projects.to_vec();
        ids.sort_unstable();
        ids.dedup();
        for project in ids {
            tx.query_one(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT pg_advisory_xact_lock(hashtextextended('form-relations:' || $1,0))",
                [project.to_string().into()],
            ))
            .await?;
        }
        Ok(Self { tx, level: PhantomData })
    }
    pub async fn forms(self, forms: &[Uuid]) -> Result<LockGuard<'a, Form>, ApiError> {
        let mut ids = forms.to_vec();
        ids.sort_unstable();
        ids.dedup();
        for id in &ids {
            self.tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT pg_advisory_xact_lock(hashtextextended($1,19019))",
                    [id.to_string().into()],
                ))
                .await?;
            self.tx
                .query_one(Statement::from_sql_and_values(
                    DbBackend::Postgres,
                    "SELECT pg_advisory_xact_lock(hashtext('forms.autonumber:' || $1))",
                    [id.to_string().into()],
                ))
                .await?;
        }
        self.tx
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id FROM project_forms WHERE id=ANY($1) ORDER BY id FOR UPDATE",
                [ids.into()],
            ))
            .await?;
        Ok(LockGuard {
            tx: self.tx,
            level: PhantomData,
        })
    }
}

impl LockGuard<'_, Form> {
    pub async fn records(self, ids: Vec<Uuid>) -> Result<(), ApiError> {
        self.tx
            .query_all(Statement::from_sql_and_values(
                DbBackend::Postgres,
                "SELECT id FROM form_records WHERE id=ANY($1) ORDER BY id FOR UPDATE",
                [ids.into()],
            ))
            .await?;
        Ok(())
    }
}

/// Acquire all project fences before the first form advisory or row lock.
pub async fn for_forms<'a>(tx: &'a DatabaseTransaction, ids: &[Uuid]) -> Result<LockGuard<'a, Form>, ApiError> {
    let projects = tx
        .query_all(Statement::from_sql_and_values(
            DbBackend::Postgres,
            "SELECT DISTINCT project_id FROM project_forms WHERE id=ANY($1)",
            [ids.to_vec().into()],
        ))
        .await?
        .iter()
        .map(|row| row.try_get("", "project_id"))
        .collect::<Result<Vec<_>, _>>()?;
    LockGuard::projects(tx, &projects).await?.forms(ids).await
}
