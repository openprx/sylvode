//! Independent form write audits, collected without acquiring another connection under form locks.

use std::{future::Future, pin::Pin, sync::Arc};

use parking_lot::Mutex;
use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, Statement, TransactionTrait};

use crate::{
    error::ApiError,
    events::{BusinessEventInput, insert_business_event},
};

// A legacy invocation and its event count as one entry; field-rule invocations count as one.
const MAX_ENTRIES: usize = 64;
type EndTransaction = Pin<Box<dyn Future<Output = Result<(), DbErr>> + Send>>;

pub struct Audit {
    pub statement: Statement,
    pub event: Option<BusinessEventInput>,
}

#[derive(Default)]
struct Batch {
    entries: Vec<Audit>,
    dropped: u64,
}

struct Owner {
    db: DatabaseConnection,
    batch: Mutex<Batch>,
}

/// Cloned into detached hook tasks so cancellation cannot discard an unfinished hook's audit.
#[derive(Clone)]
pub struct Collector(Arc<Owner>);

tokio::task_local! {
    static CURRENT: Collector;
}

pub fn current() -> Option<Collector> {
    CURRENT.try_with(Clone::clone).ok()
}

impl Collector {
    pub(crate) fn new(db: &DatabaseConnection) -> Self {
        Self(Arc::new(Owner {
            db: db.clone(),
            batch: Mutex::new(Batch::default()),
        }))
    }

    pub fn push(&self, audit: Audit) {
        let mut batch = self.0.batch.lock();
        if batch.entries.len() < MAX_ENTRIES {
            batch.entries.push(audit);
        } else {
            batch.dropped = batch.dropped.saturating_add(1);
        }
    }

    pub async fn scope<F: Future>(&self, future: F) -> F::Output {
        CURRENT.scope(self.clone(), future).await
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        let Batch { entries, dropped } = std::mem::take(self.batch.get_mut());
        if dropped > 0 {
            tracing::warn!(
                dropped,
                limit = MAX_ENTRIES,
                "form write audit entries dropped at the per-transaction limit"
            );
        }
        if entries.is_empty() {
            return;
        }
        let db = self.db.clone();
        // The last producer owns this single audit writer. The transaction owner (including its
        // cancellation cleanup) releases its collector only after the transaction has ended.
        tokio::spawn(async move {
            if write_batch(&db, entries).await.is_err() {
                // Database error text may contain values; only a fixed message is safe here.
                tracing::warn!("the deferred form write audit batch was not stored");
            }
        });
    }
}

async fn write_batch(db: &DatabaseConnection, entries: Vec<Audit>) -> Result<(), ApiError> {
    let tx = db.begin().await?;
    for audit in entries {
        tx.execute(audit.statement).await?;
        if let Some(event) = audit.event {
            insert_business_event(&tx, event).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Owns the form write transaction and the batch through success, refusal and request cancellation.
/// Keep this owner until the caller has finished its transaction, including Flow lineage/outbox.
pub struct WriteTransaction {
    tx: Option<DatabaseTransaction>,
    ending: Mutex<Option<EndTransaction>>,
    collector: Collector,
}

impl WriteTransaction {
    pub fn new(db: &DatabaseConnection, tx: DatabaseTransaction) -> Self {
        Self {
            tx: Some(tx),
            ending: Mutex::new(None),
            collector: Collector::new(db),
        }
    }

    pub fn connection(&self) -> Result<&DatabaseTransaction, ApiError> {
        self.tx.as_ref().ok_or(ApiError::Internal)
    }

    pub async fn scope<F: Future>(&self, future: F) -> F::Output {
        self.collector.scope(future).await
    }

    /// Ends the transaction before returning either the write's result or its refusal.
    pub async fn finish<T, E: From<DbErr>>(mut self, result: Result<T, E>) -> Result<T, E> {
        let tx = self
            .tx
            .take()
            .ok_or_else(|| E::from(DbErr::Custom("form write transaction already ended".to_string())))?;
        // Keep ownership of the completion future across await. Cancellation transfers this exact
        // future to the cleanup task instead of cancelling COMMIT and racing a queued rollback.
        *self.ending.get_mut() = Some(if result.is_ok() {
            Box::pin(tx.commit())
        } else {
            Box::pin(tx.rollback())
        });
        let completion = match self.ending.get_mut() {
            Some(end) => end.await,
            None => {
                return Err(E::from(DbErr::Custom(
                    "form write transaction completion missing".to_string(),
                )));
            }
        };
        self.ending.get_mut().take();
        match result {
            Ok(value) => completion.map(|()| value).map_err(E::from),
            Err(error) => {
                if completion.is_err() {
                    tracing::warn!("form write rollback failed before audit flush");
                }
                Err(error)
            }
        }
    }
}

impl Drop for WriteTransaction {
    fn drop(&mut self) {
        let end = self.tx.take().map_or_else(
            || self.ending.get_mut().take(),
            |tx| Some(Box::pin(tx.rollback()) as EndTransaction),
        );
        if let Some(end) = end {
            // Async Drop needs a detached cleanup task. It only ends the existing transaction;
            // retaining the collector prevents the audit writer from spawning until that ends.
            let collector = self.collector.clone();
            tokio::spawn(async move {
                if end.await.is_err() {
                    tracing::warn!("form write transaction completion failed before audit flush");
                }
                drop(collector);
            });
        }
    }
}
