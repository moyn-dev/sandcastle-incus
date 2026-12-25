use laravel::queue::{Queueable, job};

use crate::actions::jobs::End;
use crate::actions::launch;
use crate::models::Job;

/// The queued work of a Launch of a Box for a link (#613). It carries no GitHub token. The thread
/// holds the person's prompt and the link's framed source: the draft is gone by now.
#[derive(Queueable)]
pub struct LaunchLinkBox {
    pub job: Job,
    pub thread: launch::FirstThread,
}

#[job(tries = 2, timeout = 30.minutes())]
impl LaunchLinkBox {
    async fn handle(self) -> laravel::Result<()> {
        launch::run_link(self.job, self.thread).await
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
