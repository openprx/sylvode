//! The one-time upgrade check of stored Flow tree histories (SV-14): re-imports every document's
//! history with the patched Loro and prints, as JSON, the documents whose history it refuses.
//! Read-only. Exits 0 when no document is refused, 2 when some are, 1 on an error.

use std::io::Write as _;

use api::flow::collab::integrity::tree_history_findings;
use sea_orm::Database;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let database_url =
        std::env::var("SYLVODE_DATABASE_URL").map_err(|_| anyhow::anyhow!("SYLVODE_DATABASE_URL is required"))?;
    let db = Database::connect(database_url).await?;
    let scan = tree_history_findings(&db)
        .await
        .map_err(|error| anyhow::anyhow!("tree history scan failed: {error}"))?;
    let mut stdout = std::io::stdout().lock();
    writeln!(stdout, "{}", serde_json::to_string(&scan)?)?;
    stdout.flush()?;
    db.close().await?;
    if !scan.findings.is_empty() {
        std::process::exit(2);
    }
    Ok(())
}
