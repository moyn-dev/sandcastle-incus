use laravel::auth::social::Token;
use laravel::crypt;
use laravel::queue::{Queueable, job};

use crate::actions::jobs::End;
use crate::actions::launch;
use crate::models::Job;

/// The queued work of a Launch. Every step skips what is there already, so a second attempt
/// after an interruption, and a second Launch of the same target, repair the Box.
#[derive(Queueable)]
pub struct LaunchBox {
    pub job: Job,
    /// The launcher's GitHub token, encrypted with `APP_KEY`.
    pub token: String,
    /// The thread the launcher gave, started in place of the default one (#438). A job queued
    /// before it has none.
    pub thread: Option<launch::FirstThread>,
    /// Whether to link the Box into the launcher's T3 hub (#445). `None`, also for a job queued
    /// before it, follows the hub's own setting.
    pub link_to_hub: Option<bool>,
    /// Whether to restart a T3 that runs another version than the installed one, which ends the
    /// Box's agent sessions. `None` for a job queued before it, as `false`.
    pub update_t3: Option<bool>,
}

// A Launch takes minutes: the Box's tools, the repository's setup task. The worker is stopped
// with the Kitchen on an update, and the interrupted attempt counts, so there are two. A cold
// build of a Dockerfile image (#472) is not part of the attempt: the Launch waits for its build
// without a worker (`AwaitDockerfileImage`).
#[job(tries = 2, timeout = 30.minutes())]
impl LaunchBox {
    async fn handle(self) -> laravel::Result<()> {
        let token: Token = crypt::decrypt(&self.token)?;

        launch::run(
            self.job,
            token,
            self.thread,
            self.link_to_hub,
            self.update_t3 == Some(true),
        )
        .await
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
