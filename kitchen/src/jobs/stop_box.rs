use laravel::queue::{Queueable, job};

use crate::actions::jobs::{self, End};
use crate::actions::stop;
use crate::models::Job;

/// The queued work of stopping a Box: note whether its work is all pushed, then stop it.
#[derive(Queueable)]
pub struct StopBox {
    pub job: Job,
}

#[job(tries = 2, timeout = 10.minutes())]
impl StopBox {
    async fn handle(self) -> laravel::Result<()> {
        stop::run(self.job).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        jobs::end(
            &self.job,
            End::failed(None, "The Kitchen stopped during the stop. Stop the Box again."),
        )
        .await?;

        Ok(())
    }
}
