use laravel::console::{Console, command};
use laravel::db;

use crate::actions::agent_sessions::index;
use crate::models::Archive;

/// Index the agent sessions of every archive and capture whose index is behind, until none is: the backfill of the sessions explorer. The scheduler does the same a few archives at a time.
#[command("sessions:index")]
pub async fn sessions_index(
    /// Read every archive again, also those the index has read.
    #[arg(long)]
    again: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    if again {
        db::query!("UPDATE archives SET index_version = 0, index_attempts = 0, index_retry_at = NULL")
            .update()
            .await?;
    }
    let behind = index::behind_count().await?;
    console.line(format!("{behind} archives to index."));
    // A run takes only archives that are not waiting, and each it takes is read or waits after,
    // so the loop ends. What is read is what is no longer behind: a failure is no progress.
    while index::run(index::BATCH).await? > 0 {
        let read = behind.saturating_sub(index::behind_count().await?);
        console.line(format!("{read} of {behind} read."));
    }
    let sessions = crate::models::AgentSession::query().count().await?;
    let archives = Archive::query().count().await?;
    console.line(format!("{sessions} sessions indexed from {archives} archives."));

    Ok(())
}
