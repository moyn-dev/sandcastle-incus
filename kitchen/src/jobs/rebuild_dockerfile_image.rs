use laravel::auth::social::Token;
use laravel::crypt;
use laravel::queue::{Queueable, job};

use crate::actions::jobs::{self, End};
use crate::actions::launch;
use crate::models::Job;

/// The queued work of a build of a repository's Dockerfile image (#472): a Launch's build
/// (`JobKind::Build`) or a Kitchen admin's rebuild (`JobKind::Rebuild`).
#[derive(Queueable)]
pub struct RebuildDockerfileImage {
    pub job: Job,
    /// The GitHub token of who started it, encrypted with `APP_KEY`, to read the default branch.
    pub token: String,
}

// A build takes up to `BUILD_DEADLINE` (30 minutes). It runs on the bakes' queue and worker, so no
// Launch waits behind it for a worker. Every build runs there, one at a time, so a build job that
// begins finds no other build's lock held except by an attempt that was killed.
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
                "The Kitchen stopped twice during this build. The Dockerfile image is as it was; launch or rebuild again.",
            ),
        )
        .await?;

        Ok(())
    }
}
