use laravel::queue::{Queueable, job};

use crate::actions::dockerfile_images;

/// Deletes the Dockerfile images nothing needs (#472). It runs on the queue `bakes`, so it never
/// runs beside a build of one: those run there too, one at a time.
#[derive(Queueable)]
pub struct CollectDockerfileImages;

#[job(queue = "bakes", timeout = 30.minutes())]
impl CollectDockerfileImages {
    async fn handle(self) -> laravel::Result<()> {
        let collected = dockerfile_images::collect(dockerfile_images::Collect::default()).await?;
        if !collected.deleted.is_empty() || !collected.failed.is_empty() {
            tracing::info!(
                deleted = collected.deleted.len(),
                kept = collected.kept.len(),
                failed = collected.failed.len(),
                "Dockerfile images collected"
            );
        }

        Ok(())
    }
}
