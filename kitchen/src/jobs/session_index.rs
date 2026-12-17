use laravel::queue::{Queueable, job};

use crate::actions::agent_sessions::index;

/// A few archives and captures whose session index is behind, read again (#436).
#[derive(Queueable)]
pub struct IndexSessions;

#[job(queue = "sessions", timeout = 30.minutes())]
impl IndexSessions {
    async fn handle(self) -> laravel::Result<()> {
        index::run(index::BATCH).await?;

        Ok(())
    }
}

/// A snapshot of the sessions of each running Box, kept as its capture (#436).
#[derive(Queueable)]
pub struct CaptureSessions;

#[job(queue = "sessions", timeout = 30.minutes())]
impl CaptureSessions {
    async fn handle(self) -> laravel::Result<()> {
        crate::actions::session_capture::capture_due().await
    }
}
