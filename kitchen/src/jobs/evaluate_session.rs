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
}
