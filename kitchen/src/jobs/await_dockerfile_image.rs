use laravel::auth::social::Token;
use laravel::crypt;
use laravel::queue::{Queueable, job};

use crate::actions::jobs::End;
use crate::actions::launch::{self, Waiting};
use crate::models::Job;

/// One poll of a Launch that waits for its Dockerfile image's build (#472). It holds the worker
/// for a moment, unless the build is done: then it runs the Launch, as `LaunchBox` does.
#[derive(Queueable)]
pub struct AwaitDockerfileImage {
    pub job: Job,
    /// The launcher's GitHub token, encrypted with `APP_KEY`.
    pub token: String,
    pub thread: Option<launch::FirstThread>,
    pub link_to_hub: Option<bool>,
    pub waiting: Waiting,
}

// Its last poll runs the Launch, so it has a Launch's time.
#[job(tries = 2, timeout = 30.minutes())]
impl AwaitDockerfileImage {
    async fn handle(self) -> laravel::Result<()> {
        let token: Token = crypt::decrypt(&self.token)?;

        launch::await_image(self.job, token, self.thread, self.link_to_hub, self.waiting).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        launch::conclude(
            &self.job,
            End::failed(
                None,
                "The Kitchen stopped during the launch. Launch again: a second launch repairs the Box.",
            ),
        )
        .await
    }
}
