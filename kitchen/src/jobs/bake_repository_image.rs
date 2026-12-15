use laravel::queue::{Queueable, job};

use crate::actions::jobs::{self, End};
use crate::actions::launch;
use crate::models::Job;

/// The queued work of a bake of a Repository image (#395). It needs no person's token: it runs
/// with the Kitchen's GitHub App alone.
#[derive(Queueable)]
pub struct BakeRepositoryImage {
    pub job: Job,
}

// A bake takes a slow Launch and an image save. The worker is stopped with the Kitchen on an
// update, and the interrupted attempt counts, so there are two. Bakes have their own queue and
// worker (`kitchen-bake.service`), so a Launch never waits behind one.
#[job(queue = "bakes", tries = 2, timeout = 30.minutes())]
impl BakeRepositoryImage {
    async fn handle(self) -> laravel::Result<()> {
        launch::bake(self.job).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        jobs::end(
            &self.job,
            End::failed(
                None,
                "The Kitchen stopped during the bake. The Repository image is as it was; the next bake starts over.",
            ),
        )
        .await?;

        Ok(())
    }
}
