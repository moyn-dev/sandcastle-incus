use laravel::console::{Console, command};

use crate::actions::box_changes::{self, upstream};

/// Ask GitHub now about the tools and packs a Launch installs, as the scheduler does every 30
/// minutes, for every Box's preview of a relaunch (#548).
#[command("upstream:refresh")]
pub async fn refresh(console: &mut Console) -> laravel::Result<()> {
    box_changes::remember_files().await?;
    upstream::refresh().await?;
    console.info("Asked GitHub. A failure or a rate limit is kept with the last answer, and the preview says why.");

    Ok(())
}
