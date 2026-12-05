use laravel::auth::social::Token;
use laravel::crypt;
use laravel::queue::{Queueable, job};

use crate::actions::cleanup;

/// One run of Cleanup over the Boxes.
#[derive(Queueable)]
pub struct RunCleanup {
    pub run_id: u64,
    /// The GitHub token of the Kitchen admin who started the run, encrypted with `APP_KEY`. The
    /// run reads issue states with it and nothing else. A scheduled run has none.
    pub token: Option<String>,
}

// A run stops each idle Box in turn, and one stop may take minutes. It is tried once: a run that
// was interrupted is failed by the next one, which decides from what it finds.
#[job(tries = 1, timeout = 60.minutes())]
impl RunCleanup {
    async fn handle(self) -> laravel::Result<()> {
        let token: Option<Token> = self.token.as_deref().and_then(|token| crypt::decrypt(token).ok());

        cleanup::run(self.run_id, token).await
    }

    async fn failed(self, _error: &laravel::Error) -> laravel::Result<()> {
        cleanup::fail(self.run_id, "The Kitchen stopped during the run.").await
    }
}
