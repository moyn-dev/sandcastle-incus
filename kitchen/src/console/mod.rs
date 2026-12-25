mod dockerfile_images;
mod github_app;
mod images;
mod secrets;
mod sessions;
mod upstream;

use laravel::schedule::{self, Schedule};

use crate::jobs::{CaptureSessions, CollectDockerfileImages, IndexSessions, RefreshOutcomes};

#[schedule::tasks]
fn schedule(schedule: &mut Schedule) {
    schedule.call(expire_archives).hourly();
    schedule.call(sweep_link_drafts).daily();
    schedule.call(cleanup_when_due).every_minute();
    schedule.call(bake_when_due).every_minute();
    schedule.call(sample_box_usage).every_minute();
    schedule.call(give_up_stalled_image_waits).every_minute();
    // Ends Workstation links that went stale and reads closed windows (ADR-0009, decision 15).
    schedule.call(sweep_workstation_links).every_five_minutes();
    // What GitHub lists of the tools and packs a Launch installs, for every Box's preview (#548).
    schedule.call(refresh_upstream).every_thirty_minutes();
    // The Box image's builds and their tool versions, for the Tools page (#576).
    schedule.call(read_box_images).every_thirty_minutes();
    // On the queue `bakes`, behind any build of a Dockerfile image (#472).
    schedule.job(CollectDockerfileImages).hourly();
    // These run on the queue `sessions`, which the bake worker takes, so none holds up the
    // scheduler's minute nor a Launch.
    schedule.job(CaptureSessions).every_fifteen_minutes();
    schedule.job(IndexSessions).every_five_minutes();
    schedule.job(RefreshOutcomes).every_fifteen_minutes();
}

async fn sweep_workstation_links() -> laravel::Result<()> {
    crate::actions::workstation_links::sweep().await
}

async fn give_up_stalled_image_waits() -> laravel::Result<()> {
    let ended = crate::actions::launch::give_up_stalled_image_waits().await?;
    if ended > 0 {
        tracing::warn!(
            ended,
            "Launches whose wait for a Dockerfile image lost its poll were ended"
        );
    }

    Ok(())
}

async fn refresh_upstream() -> laravel::Result<()> {
    crate::actions::box_changes::remember_files().await?;
    crate::actions::box_changes::upstream::refresh().await
}

async fn read_box_images() -> laravel::Result<()> {
    if let Err(error) = crate::actions::box_images::refresh().await {
        tracing::warn!(%error, "the Box image's builds were not read; the Tools page says so");
    }

    Ok(())
}

async fn sample_box_usage() -> laravel::Result<()> {
    crate::actions::box_usage::sample().await
}

async fn bake_when_due() -> laravel::Result<()> {
    crate::actions::repository_image::bake_when_due().await
}

async fn sweep_link_drafts() -> laravel::Result<()> {
    let removed = crate::actions::links::drafts::sweep().await?;
    if removed > 0 {
        tracing::info!(removed, "Link drafts removed after seven days");
    }

    Ok(())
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
