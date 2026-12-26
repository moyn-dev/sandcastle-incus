use laravel::queue::{Queueable, job};

use crate::actions::box_keep::{self, KeepDirectory};
use crate::actions::jobs::{self, End};
use crate::models::Job;

/// The queued work of Keep this (#613, ADR-0008 decision 24). It carries no token: both are
/// minted inside the job and dropped there. The directory is the sheet's, relative to `~/link`.
#[derive(Queueable)]
pub struct KeepLinkBox {
    pub job: Job,
    pub directory: Option<KeepDirectory>,
}

#[job(tries = 2, timeout = 30.minutes())]
impl KeepLinkBox {
    async fn handle(self) -> laravel::Result<()> {
        box_keep::run(self.job, self.directory).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        jobs::end(
            &self.job,
            End::failed(
                None,
                "The Kitchen stopped during the Keep. Look at the repository on GitHub before you keep again.",
            ),
        )
        .await?;

        Ok(())
    }
}
