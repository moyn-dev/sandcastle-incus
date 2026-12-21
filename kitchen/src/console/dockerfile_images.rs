use laravel::console::{Console, command};

use crate::actions::dockerfile_images::{self, Collect, GRACE_HOURS};

/// Delete the Dockerfile images (#472) nothing needs, as the hourly schedule does: not a repository's current image or the one before it, not one a Box was created from, not one a Launch is about to boot, and never an image the Kitchen did not import. Prints each fingerprint.
#[command("images:collect")]
pub async fn collect(
    /// Report what would go and delete nothing.
    #[arg(long)]
    dry_run: bool,
    /// Keep images younger than this many hours (the schedule keeps 6).
    #[arg(long)]
    grace_hours: Option<i64>,
    console: &mut Console,
) -> laravel::Result<()> {
    let collected = dockerfile_images::collect(Collect {
        grace_hours: grace_hours.unwrap_or(GRACE_HOURS),
        act: !dry_run,
    })
    .await?;
    let verb = if dry_run { "would delete" } else { "deleted" };
    for fingerprint in &collected.deleted {
        console.line(format!("{verb} {fingerprint}"));
    }
    for fingerprint in &collected.kept {
        console.line(format!(
            "kept {fingerprint}: a Box was created from it or a Launch leased it"
        ));
    }
    for fingerprint in &collected.failed {
        console.line(format!("failed {fingerprint}: sc image rm did not remove it"));
    }
    console.line(format!(
        "{} {verb}, {} kept, {} failed",
        collected.deleted.len(),
        collected.kept.len(),
        collected.failed.len()
    ));

    Ok(())
}
