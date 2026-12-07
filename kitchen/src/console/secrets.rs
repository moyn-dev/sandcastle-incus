use laravel::console::{Console, command};

use crate::actions::github::Repository;
use crate::actions::repository_secrets;
use crate::models::User;

/// List the repository secrets no repository got: each was set before the repository that has its
/// name now was created. Never a value.
#[command("secrets:leftovers")]
pub async fn leftovers(console: &mut Console) -> laravel::Result<()> {
    let rows = repository_secrets::leftovers().await?;
    if rows.is_empty() {
        console.info("No repository secret is left over from an earlier repository.");
        return Ok(());
    }
    for row in rows {
        let set_by = User::find(row.set_by)
            .await?
            .map_or_else(|| format!("user {}", row.set_by), |user| user.login);
        console.line(format!(
            "{}/{} {}, set {} by {set_by}. The repository of that name on GitHub, id {}, is newer.",
            row.owner,
            row.repo,
            row.name,
            row.set_at,
            row.newer_repository_id.unwrap_or_default(),
        ));
    }

    Ok(())
}

/// Remove the leftover repository secrets under a name. The values are gone for good, so it does nothing without --yes.
#[command("secrets:remove-leftovers")]
pub async fn remove_leftovers(
    /// The name the leftovers are under, as owner/name.
    repository: String,
    /// Confirm the removal.
    #[arg(long)]
    yes: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let repository: Repository = repository.parse()?;
    if !yes {
        return Err(laravel::Error::msg(format!(
            "refusing to remove the leftover secrets under {repository} without --yes"
        )));
    }
    let removed = repository_secrets::remove_leftovers(&repository).await?;
    console.line(format!(
        "Removed {removed} leftover secret{} under {repository}.",
        if removed == 1 { "" } else { "s" }
    ));

    Ok(())
}
