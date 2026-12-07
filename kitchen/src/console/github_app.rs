use laravel::config::Section;
use laravel::console::{Console, command};

use crate::actions::github_app;
use crate::config::github::GitHub;

/// Print a one-time link that sets up the Kitchen's GitHub App. Prints nothing when none is needed.
#[command("github-app:setup-link")]
pub async fn setup_link(console: &mut Console, github: Section<GitHub>) -> laravel::Result<()> {
    if github.simulate_token.is_some() {
        console.info("GitHub is simulated here, so the Kitchen needs no GitHub App.");
        return Ok(());
    }
    if github_app::has_configured_client() {
        console.info("Sign-in uses the client ID and secret given at deploy, so no setup link is needed.");
        return Ok(());
    }
    if let Some(app) = github_app::stored().await? {
        console.info(format!(
            "The Kitchen already has its GitHub App, {}. A Kitchen admin changes it at /admin/github-app.",
            app.name
        ));
        return Ok(());
    }

    console.line(github_app::mint_setup_link().await?);

    Ok(())
}

/// Print whether the Kitchen can give a Box a GitHub token: `ready`, or `no-app` when it has no GitHub App of its own.
#[command("github-app:box-tokens")]
pub async fn box_tokens(console: &mut Console) -> laravel::Result<()> {
    console.line(if github_app::serves_boxes().await? {
        "ready"
    } else {
        "no-app"
    });

    Ok(())
}

/// Print the state of an issue or pull request, read with the GitHub App's own token.
#[command("github-app:target-state")]
pub async fn target_state(
    /// The repository, as owner/name.
    repository: String,
    /// The number of the issue or pull request.
    number: u64,
    console: &mut Console,
) -> laravel::Result<()> {
    let repository = repository.parse()?;
    match github_app::target_status(&repository, number).await? {
        Ok(Some(status)) => {
            let state = serde_json::to_value(status.state)?;
            console.line(format!("{} {}", state.as_str().unwrap_or_default(), status.title));
        }
        Ok(None) => {
            return Err(laravel::Error::msg(format!(
                "{repository} has no issue or pull request {number}."
            )));
        }
        Err(unavailable) => return Err(laravel::Error::msg(unavailable.to_string())),
    }

    Ok(())
}
