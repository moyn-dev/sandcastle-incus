use laravel::queue::{Queueable, job};

use crate::actions::delete::{self, AskedBy};
use crate::actions::jobs::{self, End};
use crate::models::Job;

/// The queued work of deleting a Box: archive its sessions, verify the archive, delete its
/// Machine. Every step converges, so a second attempt after an interruption finishes the delete.
#[derive(Queueable)]
pub struct DeleteBox {
    pub job: Job,
}

// A large archive takes minutes to pack, fetch and compress, and the worker is stopped with the
// Kitchen on an update, so there are two attempts.
#[job(tries = 2, timeout = 30.minutes())]
impl DeleteBox {
    async fn handle(self) -> laravel::Result<()> {
        delete::run(self.job, AskedBy::Launcher).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        jobs::end(
            &self.job,
            End::failed(
                None,
                "The Kitchen stopped during the delete. The Box stays until its archive is kept; delete it again.",
            ),
        )
        .await?;

        Ok(())
    }
}
