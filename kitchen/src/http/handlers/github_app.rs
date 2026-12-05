use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::github::Repository;
use crate::actions::github_app::{self, EVENTS, PERMISSIONS};
use crate::actions::visibility::Viewer;
use crate::config::github::GitHub;
use crate::models::{BoxRecord, GitHubApp, GitHubInstallation, KitchenPolicy, User};

/// The GitHub App's status, for Kitchen admins: the App, where it is installed, and what is
/// missing. No secret of the App is among the props.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    github: Section<GitHub>,
) -> laravel::Result<Page> {
    user.authorize(KitchenPolicy::administer, ()).await?;

    let app = github_app::stored().await?;
    let sign_in = if github.simulate_token.is_some() {
        "simulated"
    } else if github_app::has_configured_client() {
        "configured"
    } else if app.is_some() {
        "stored"
    } else {
        "missing"
    };

    let (installations, github_error) = match &app {
        Some(app) => match github_app::sync(app).await {
            Ok(installations) => (installations, None),
            Err(error) => {
                tracing::warn!("could not ask GitHub where the App is installed: {error}");
                (
                    GitHubInstallation::all().await?,
                    Some("GitHub did not answer, so this is what its webhooks last said.".to_owned()),
                )
            }
        },
        None => (Vec::new(), None),
    };
    let mut viewer = Viewer::new(&session, &user);
    let missing = match &app {
        Some(app) => missing(app, &installations, github.org.as_deref(), &mut viewer).await?,
        None if sign_in == "missing" => vec!["The Kitchen has no GitHub App, so nobody can sign in.".to_owned()],
        None => Vec::new(),
    };
    let own: Vec<String> = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id))
        .get()
        .await?
        .into_iter()
        .map(|record| format!("{}/{}", record.owner, record.repo).to_ascii_lowercase())
        .collect();
    let mut shown = Vec::new();
    for installation in &installations {
        shown.push(installation_props(installation, github.org.as_deref(), &own, &mut viewer).await);
    }

    let web = laravel::config().social.github_url.trim_end_matches('/').to_owned();
    Ok(inertia::render(
        "GitHubApp/Show",
        props! {
            sign_in => sign_in,
            org => github.org.clone(),
            app => app.as_ref().map(|app| app_props(app, &web)),
            installations => shown,
            missing => missing,
            github_error => github_error,
            webhook_url => github_app::webhook_url(),
        },
    ))
}

fn app_props(app: &GitHubApp, web: &str) -> Value {
    json!({
        "name": app.name,
        "slug": app.slug,
        "app_id": app.app_id,
        "owner": app.owner,
        "html_url": app.html_url,
        "client_id": app.client_id,
        "created_at": app.created_at.to_string(),
        "install_url": format!("{web}/apps/{}/installations/new", app.slug),
    })
}

/// The permissions an installation has not granted. Reading members is an organization's
/// permission, and the Kitchen reads only the members of its own organization.
fn not_granted(installation: &GitHubInstallation, org: Option<&str>) -> Vec<String> {
    let on_org = org.is_some_and(|org| installation.account.eq_ignore_ascii_case(org));
    let needed: Vec<(&str, &str)> = PERMISSIONS
        .iter()
        .copied()
        .filter(|(name, _)| on_org || *name != "members")
        .collect();

    installation.permissions.missing(&needed)
}

/// An installation as the page shows it. A Kitchen admin is no reader of every repository, so a
/// selected repository is named only to an admin who has a Box there or whom GitHub lets read
/// it, as in [`missing`]. The others are a count, also when GitHub could not be asked.
async fn installation_props(
    installation: &GitHubInstallation,
    org: Option<&str>,
    own: &[String],
    viewer: &mut Viewer<'_>,
) -> Value {
    let mut named = None;
    let mut not_named = 0;
    if let Some(names) = &installation.repositories {
        let mut readable = Vec::new();
        for name in &names.0 {
            let can_read = own.contains(&name.to_ascii_lowercase())
                || match name.parse::<Repository>() {
                    Ok(repository) => viewer.can_read(&repository).await.unwrap_or(false),
                    Err(_) => false,
                };
            if can_read {
                readable.push(name);
            } else {
                not_named += 1;
            }
        }
        named = Some(readable);
    }

    json!({
        "account": installation.account,
        "repository_selection": installation.repository_selection,
        "repositories": named,
        "repositories_not_named": not_named,
        "suspended": installation.suspended,
        "missing_permissions": not_granted(installation, org),
    })
}

/// What an admin has to do before the App serves every Box, one sentence each. A Kitchen admin
/// is no reader of every repository: one without the App is named only to an admin who has a
/// Box there or whom GitHub lets read it, as a Box is on every list.
async fn missing(
    app: &GitHubApp,
    installations: &[GitHubInstallation],
    org: Option<&str>,
    viewer: &mut Viewer<'_>,
) -> laravel::Result<Vec<String>> {
    let mut missing = Vec::new();

    for permission in app.permissions.missing(PERMISSIONS) {
        missing.push(format!("The App does not ask for the permission {permission}."));
    }
    for event in EVENTS {
        if !app.events.0.iter().any(|subscribed| subscribed == event) {
            missing.push(format!("The App is not subscribed to the {event} event."));
        }
    }

    if let Some(org) = org
        && !installations
            .iter()
            .any(|installation| installation.account.eq_ignore_ascii_case(org))
    {
        missing.push(format!("The App is not installed on {org}."));
    }
    for installation in installations {
        if installation.suspended {
            missing.push(format!("The installation on {} is suspended.", installation.account));
        }
        for permission in not_granted(installation, org) {
            missing.push(format!(
                "The installation on {} has not granted the permission {permission}.",
                installation.account
            ));
        }
    }

    let mut uncovered: Vec<(String, String, bool)> = Vec::new();
    for record in BoxRecord::all().await? {
        if installations
            .iter()
            .any(|installation| installation.covers(&record.owner, &record.repo))
        {
            continue;
        }
        let own = record.user_id == viewer.user.id;
        match uncovered
            .iter_mut()
            .find(|(owner, repo, _)| *owner == record.owner && *repo == record.repo)
        {
            Some((_, _, has_own)) => *has_own |= own,
            None => uncovered.push((record.owner, record.repo, own)),
        }
    }
    uncovered.sort();
    let (mut unreadable, mut unasked) = (0, 0);
    for (owner, repo, own) in uncovered {
        let readable = match format!("{owner}/{repo}").parse::<Repository>() {
            _ if own => Ok(true),
            Ok(repository) => viewer.can_read(&repository).await,
            Err(_) => Ok(false),
        };
        match readable {
            Ok(true) => missing.push(format!("The App is not installed on {owner}/{repo}, which has a Box.")),
            Ok(false) => unreadable += 1,
            Err(_) => unasked += 1,
        }
    }
    if unreadable > 0 {
        missing.push(format!(
            "The App is not installed on {unreadable} more of the repositories that have a Box. You cannot read them on GitHub, so they are not named."
        ));
    }
    if unasked > 0 {
        missing.push(
            "GitHub could not be asked what you can read, so some repositories that have a Box and lack the App are not named."
                .to_owned(),
        );
    }

    Ok(missing)
}
