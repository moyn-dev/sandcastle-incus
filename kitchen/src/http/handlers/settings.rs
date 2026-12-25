use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::json;

use crate::actions::{cleanup, github, jot, sc, t3_hub};
use crate::config::cleanup::Cleanup;
use crate::models::{BoxRecord, CliToken, JotIdentity, KitchenPolicy, User};

/// Settings (#428): one page of cards that link to the pages the header once linked to, and to the
/// ones reached from elsewhere. It moves none of them.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    session: Session,
    rules: Section<Cleanup>,
) -> laravel::Result<Page> {
    let identity = JotIdentity::first_where(JotIdentity::user_id.eq(user.id)).await?;
    let tokens = CliToken::query()
        .filter(CliToken::user_id.eq(user.id))
        .order_by(CliToken::created_at.desc())
        .get()
        .await?;
    let mut repositories: Vec<String> = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id))
        .get()
        .await?
        .into_iter()
        .map(|record| format!("{}/{}", record.owner, record.repo))
        .collect();
    repositories.sort_unstable_by_key(|repository| repository.to_lowercase());
    repositories.dedup_by_key(|repository| repository.to_lowercase());

    let admin = user.can(KitchenPolicy::administer, ()).await?;
    let hub = t3_hub::hub_of(&user).await?;

    Ok(inertia::render(
        "Settings/Show",
        props! {
            version => crate::build::VERSION,
            github_signed_in => github::token(&session, &user).is_ok(),
            launch_project => sc::project().ok(),
            admin => admin,
            jot => json!({
                "token": jot::configured(&user).await?,
                "identity": identity.as_ref().map(|identity| identity.identity_id.clone()),
                "linked_at": identity.map(|identity| identity.linked_at.to_string()),
            }),
            cli_tokens => tokens.iter().map(|token| json!({
                "name": token.name,
                "created_at": token.created_at.to_string(),
                "last_used_at": token.last_used_at.map(|at| at.to_string()),
            })).collect::<Vec<_>>(),
            mcp_url => format!("{}/mcp", laravel::config().app.url.trim_end_matches('/')),
            cleanup => json!({
                "mode": cleanup::mode().await?,
                "idle_days": rules.idle_days,
                "stopped_days": rules.stopped_days,
                "closed_days": rules.closed_days,
            }),
            t3_hub => hub.map(|(hub, record)| json!({
                "machine": record.machine,
                "auto_link": hub.auto_link,
            })),
            links => json!({
                "jot": "/jot",
                "t3_hub": "/t3-hub",
                "cleanup": "/cleanup",
                "statistics": "/stats",
                "link_previews": "/links",
                "sign_out": "/sign-out",
                "github_app": admin.then_some("/admin/github-app"),
                "x_key": admin.then_some("/admin/x-key"),
                "secrets": repositories.iter().map(|repository| json!({
                    "repository": repository,
                    "href": format!("/{repository}/secrets"),
                })).collect::<Vec<_>>(),
            }),
        },
    ))
}
