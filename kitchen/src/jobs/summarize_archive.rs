use laravel::queue::{Attempt, Queueable, job};

use crate::actions::brain;
use crate::models::Summary;

/// The queued work of writing a deleted Box's page in the brain.
#[derive(Queueable)]
pub struct SummarizeArchive {
    pub summary: Summary,
}

// kitchen-setup gave a page three tries and waited ten minutes after a failed one. The model may
// take three minutes and the brain two for each of its three calls.
#[job(tries = 3, backoff = [1.minutes(), 10.minutes()], timeout = 15.minutes())]
impl SummarizeArchive {
    async fn handle(self, attempt: &Attempt) -> laravel::Result<()> {
        brain::attempt(&self.summary, attempt.number()).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        brain::give_up(&self.summary).await
    }
}
