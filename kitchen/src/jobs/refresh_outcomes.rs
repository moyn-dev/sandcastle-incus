use laravel::queue::{Queueable, job};

use crate::actions::task_outcomes;

/// Asks GitHub, as the Kitchen's App, how the tasks whose state is not final stand.
#[derive(Queueable)]
pub struct RefreshOutcomes;

#[job(queue = "sessions", timeout = 10.minutes())]
impl RefreshOutcomes {
    async fn handle(self) -> laravel::Result<()> {
        task_outcomes::refresh().await?;

        Ok(())
    }
}
