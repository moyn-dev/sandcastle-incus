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
