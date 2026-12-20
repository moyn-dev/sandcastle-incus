use laravel::auth::social::Token;
use laravel::crypt;
use laravel::queue::{Queueable, job};

use crate::actions::jobs::{self, End};
use crate::actions::launch;
use crate::models::Job;

/// The queued work of an explicit rebuild of a repository's Dockerfile image (#472).
#[derive(Queueable)]
pub struct RebuildDockerfileImage {
    pub job: Job,
    /// The Kitchen admin's GitHub token, encrypted with `APP_KEY`, to read the default branch.
    pub token: String,
}

// A build takes up to `BUILD_DEADLINE` (30 minutes). It runs on the bakes' queue and worker, so a
// Launch never waits behind it.
#[job(queue = "bakes", tries = 2, timeout = 40.minutes())]
impl RebuildDockerfileImage {
    async fn handle(self) -> laravel::Result<()> {
        let token: Token = crypt::decrypt(&self.token)?;

        launch::rebuild_dockerfile_image(self.job, token).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        jobs::end(
            &self.job,
            End::failed(
                None,
                "The Kitchen stopped during the rebuild. The Dockerfile image is as it was; rebuild again.",
            ),
        )
        .await?;

        Ok(())
    }
}
