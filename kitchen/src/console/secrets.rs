use laravel::console::{Console, command};

use crate::actions::github::Repository;
use crate::actions::repository_secrets::{self, Answer, LeftoverName, NotPlaced, Placed, Verdict};

/// What the listing prints when no row is without an id. `sc-adm` compares its output with this.
const NO_LEFTOVERS: &str = "No repository secret is left over from before the Kitchen stored GitHub's repository id.";

/// List the repository secrets from before the Kitchen stored GitHub's repository id, which no repository has, with what GitHub says about each name now and the command to place them. It changes nothing and never prints a value.
#[command("secrets:leftovers")]
pub async fn leftovers(console: &mut Console) -> laravel::Result<()> {
    let names = repository_secrets::leftovers().await?;
    if names.is_empty() {
        console.line(NO_LEFTOVERS);
        return Ok(());
    }
    for listed in names {
        for line in described(&listed) {
            console.line(line);
        }
    }

    Ok(())
}

fn described(listed: &LeftoverName) -> Vec<String> {
    let name = &listed.name;
    let count = listed.secrets.len();
    let remove = format!("kitchen secrets:remove-leftovers {name} --yes");
    let set_again = "an admin of the repository sets the values again on its secrets page";
    let (verdict, advice) = match (listed.verdict(), &listed.answer) {
        (Verdict::Candidate { placeable }, Answer::Repository(repository)) => (
            if placeable == count {
                "candidate".to_owned()
            } else {
                format!("candidate for {placeable} of {count} secrets, newer repository for the others")
            },
            vec![
                format!(
                    "The repository existed when {} set. GitHub cannot say whether it had the name {name} then: a repository that was renamed into the name since looks the same.",
                    if placeable == 1 {
                        "that value was"
                    } else {
                        "those values were"
                    }
                ),
                format!(
                    "If you know it is the repository the values were set for: kitchen secrets:place-leftovers {name} --id {} --yes",
                    repository.id()
                ),
                format!("If it is not, {set_again}, and you remove these: {remove}"),
            ],
        ),
        (Verdict::NewerRepository, _) => (
            "newer repository".to_owned(),
            vec![format!(
                "The repository was created after every value was set, so none is its own. Once {set_again}: {remove}"
            )],
        ),
        (Verdict::AnotherOwner, _) => (
            "another owner".to_owned(),
            vec![format!(
                "The Kitchen places no value across owners. Once {set_again}: {remove}"
            )],
        ),
        (Verdict::NoRepository, _) => (
            "no repository".to_owned(),
            vec![format!("If the repository is gone for good: {remove}")],
        ),
        (Verdict::CannotAsk, _) | (Verdict::Candidate { .. }, _) => (
            "cannot ask".to_owned(),
            vec!["Run `kitchen secrets:leftovers` again when that has changed.".to_owned()],
        ),
    };

    let mut lines = vec![format!("{name}: {verdict}")];
    lines.push(match &listed.answer {
        Answer::Repository(repository) => format!(
            "  GitHub now: repository {}, {repository}, created {}{}.",
            repository.id(),
            repository.created_at(),
            if listed.redirected() {
                format!(". GitHub redirects {name} to it")
            } else {
                String::new()
            }
        ),
        Answer::NoRepository => "  GitHub now: no repository of that name.".to_owned(),
        Answer::CannotAsk(why) => format!("  GitHub now: not asked. {why}"),
    });
    for secret in &listed.secrets {
        lines.push(format!("  {}, set {} by {}", secret.name, secret.set_at, secret.set_by));
    }
    lines.extend(advice.into_iter().map(|line| format!("  {line}")));

    lines
}

/// Give the leftover repository secrets under a name to the repository GitHub numbers --id, which `kitchen secrets:leftovers` printed. It refuses when GitHub's repository under the name is another one by now, and does nothing without --yes.
#[command("secrets:place-leftovers")]
pub async fn place_leftovers(
    /// The name the leftovers are under, as owner/name.
    repository: String,
    /// GitHub's id of the repository the values were set for.
    #[arg(long)]
    id: u64,
    /// Confirm that the repository with this id is the one the values were set for.
    #[arg(long)]
    yes: bool,
    console: &mut Console,
) -> laravel::Result<()> {
    let repository: Repository = repository.parse()?;
    if !yes {
        return Err(laravel::Error::msg(format!(
            "refusing to place the leftover secrets under {repository} without --yes"
        )));
    }
    let Some(done) = repository_secrets::place_leftovers(&repository, id).await? else {
        console.line(format!("No secret is left over under {repository}."));
        return Ok(());
    };
    let Placed {
        repository: now,
        placed,
        superseded,
        older,
    } = match done {
        Ok(placed) => placed,
        Err(NotPlaced(why)) => {
            return Err(laravel::Error::msg(format!(
                "nothing was placed: {why} See `kitchen secrets:leftovers`."
            )));
        }
    };
    if placed > 0 {
        console.line(format!(
            "{repository}: {} now with {now}, GitHub's repository {id}.",
            secrets(placed, "is", "are")
        ));
    }
    if superseded > 0 {
        console.line(format!(
            "{repository}: {} removed, because {now} holds a later value of {}.",
            secrets(superseded, "was", "were"),
            if superseded == 1 { "it" } else { "each" }
        ));
    }
    if older > 0 {
        console.line(format!(
            "{repository}: {} without a repository. {now} was created after {} set.",
            secrets(older, "stays", "stay"),
            if older == 1 { "it was" } else { "they were" }
        ));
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
