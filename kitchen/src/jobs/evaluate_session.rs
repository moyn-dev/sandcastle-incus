use laravel::queue::{Queueable, job};

use crate::actions::agent_sessions::evaluation;

/// A person asked for a session's evaluation (#436).
#[derive(Queueable)]
pub struct EvaluateSession {
    pub session_id: u64,
}

#[job(queue = "sessions", timeout = 5.minutes())]
impl EvaluateSession {
    async fn handle(self) -> laravel::Result<()> {
        evaluation::evaluate(self.session_id).await
    }

    /// The worker stopped or ran out of time: without this the evaluation would stay pending.
    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        evaluation::stopped(self.session_id).await
    }
}
