mod github_app;
mod secrets;

use laravel::schedule::{self, Schedule};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.call(expire_archives).hourly();
    schedule.call(cleanup_when_due).every_minute();
    schedule.call(bake_when_due).every_minute();
}

async fn bake_when_due() -> laravel::Result<()> {
    crate::actions::repository_image::bake_when_due().await
}

async fn expire_archives() -> laravel::Result<()> {
    let removed = crate::actions::archives::expire().await?;
    if removed > 0 {
        tracing::info!(removed, "archives removed after their keep time");
    }

    Ok(())
}

async fn cleanup_when_due() -> laravel::Result<()> {
    crate::actions::cleanup::start_when_due().await
}
