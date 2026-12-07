use laravel::console::{Console, command};

use crate::actions::github::Repository;
use crate::actions::repository_secrets::{self, Backfilled, BackfilledName};
use crate::models::User;

/// Give every repository secret from before the Kitchen stored GitHub's repository id the id of the repository that has its name now, asked with the Kitchen's GitHub App. A second run changes nothing.
#[command("secrets:backfill")]
pub async fn backfill(console: &mut Console) -> laravel::Result<()> {
    let names = repository_secrets::backfill().await?;
    if names.is_empty() {
        console.line("No repository secret waits for its repository's id.");
        return Ok(());
    }
    for BackfilledName { name, outcome } in names {
        match outcome {
            Backfilled::Found {
                repository,
                placed,
                superseded,
                older,
            } => {
                let id = repository.id();
                if placed > 0 {
                    console.line(format!(
                        "{name}: {} now with {repository}, GitHub's repository {id}.",
                        secrets(placed, "is", "are")
                    ));
                }
                if superseded > 0 {
                    console.line(format!(
                        "{name}: {} removed, because {repository} holds a later value of {}.",
                        secrets(superseded, "was", "were"),
                        if superseded == 1 { "it" } else { "each" }
                    ));
                }
                if older > 0 {
                    console.line(format!(
                        "{name}: {} left over. {repository}, GitHub's repository {id}, was created after {} set. See `kitchen secrets:leftovers`.",
                        secrets(older, "is", "are"),
                        if older == 1 { "it was" } else { "they were" }
                    ));
                }
            }
            Backfilled::NoRepository { rows } => console.line(format!(
                "{name}: {} left over. GitHub has no repository of that name. See `kitchen secrets:leftovers`.",
                secrets(rows, "is", "are")
            )),
            Backfilled::Waiting { rows, why } => console.line(format!(
                "{name}: {}. {why} Run `kitchen secrets:backfill` again when that has changed.",
                secrets(rows, "waits", "wait")
            )),
        }
    }

    Ok(())
}

fn secrets(count: u64, one: &str, many: &str) -> String {
    if count == 1 {
        format!("1 secret {one}")
    } else {
        format!("{count} secrets {many}")
    }
}

/// List the repository secrets from before the Kitchen stored GitHub's repository id that no repository has, and why. Never a value.
#[command("secrets:leftovers")]
pub async fn leftovers(console: &mut Console) -> laravel::Result<()> {
    let rows = repository_secrets::leftovers().await?;
    if rows.is_empty() {
        console.info("No repository secret is left over from before the Kitchen stored GitHub's repository id.");
        return Ok(());
    }
    for row in rows {
        let set_by = User::find(row.set_by)
            .await?
            .map_or_else(|| format!("user {}", row.set_by), |user| user.login);
        let why = match (row.newer_repository_id, row.orphaned_at) {
            (Some(id), _) => format!("The repository of that name on GitHub, id {id}, is newer."),
            (None, Some(asked)) => format!("GitHub had no repository of that name on {asked}."),
            (None, None) => "It waits for `kitchen secrets:backfill`.".to_owned(),
        };
        console.line(format!(
            "{}/{} {}, set {} by {set_by}. {why}",
            row.owner, row.repo, row.name, row.set_at,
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
