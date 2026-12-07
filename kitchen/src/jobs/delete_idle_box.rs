use laravel::queue::{Queueable, job};

use crate::actions::delete::{self, AskedBy};
use crate::actions::jobs::{self, End};
use crate::models::Job;

/// Cleanup's delete of a stopped Box. It is `DeleteBox` with two conditions: the Box is stopped
/// when the job begins, and its work is all pushed when asked right before its Machine goes.
#[derive(Queueable)]
pub struct DeleteIdleBox {
    pub job: Job,
}

#[job(tries = 2, timeout = 30.minutes())]
impl DeleteIdleBox {
    async fn handle(self) -> laravel::Result<()> {
        delete::run(self.job, AskedBy::Cleanup).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        jobs::end(
            &self.job,
            End::failed(
                None,
                "The Kitchen stopped during Cleanup's delete. The Box stays; a later run of Cleanup decides again.",
            ),
        )
        .await?;

        Ok(())
    }
}
