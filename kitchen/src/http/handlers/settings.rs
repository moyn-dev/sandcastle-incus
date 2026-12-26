use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::inertia::{self, Page, props};
use laravel::prelude::*;
use serde_json::{Value, json};

use crate::actions::workstations::{self, Access};
use crate::actions::{cleanup, github, jot, sc, workstation_keys, workstation_mcp};
use crate::config::cleanup::Cleanup;
use crate::models::{BoxRecord, CliToken, JotIdentity, KitchenPolicy, User, WorkstationLink, WorkstationRule};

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
        .filter_map(|record| Some(record.target().ok()?.repository()?.to_string()))
        .collect();
    repositories.sort_unstable_by_key(|repository| repository.to_lowercase());
    repositories.dedup_by_key(|repository| repository.to_lowercase());

    let admin = user.can(KitchenPolicy::administer, ()).await?;
    let app_url = laravel::config().app.url.trim_end_matches('/').to_owned();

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
            mcp_url => format!("{app_url}/mcp"),
            workstations => workstations_props(&user).await?,
            sign_up_command => format!("sc workstation sign-up --kitchen {app_url}"),
            access_levels => Access::ALL.iter().map(|access| access.as_flag()).collect::<Vec<_>>(),
            most_boxes => workstation_mcp::MOST_BOXES,
            cleanup => json!({
                "mode": cleanup::mode().await?,
                "idle_days": rules.idle_days,
                "stopped_days": rules.stopped_days,
                "closed_days": rules.closed_days,
            }),
            links => json!({
                "jot": "/jot",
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

/// The person's Workstations and rules for Settings. Never a key, a hash or a code: each row is
/// built here field by field.
async fn workstations_props(user: &User) -> laravel::Result<Value> {
    let own = workstations::owned(user.id).await?;
    let ids: Vec<u64> = own.iter().map(|workstation| workstation.id).collect();
    let links = WorkstationLink::query()
        .filter(WorkstationLink::workstation_id.is_in(ids))
        .order_by(WorkstationLink::id.desc())
        .get()
        .await?;
    let box_ids: Vec<u64> = links.iter().map(|link| link.box_id).collect();
    let records = BoxRecord::query().filter(BoxRecord::id.is_in(box_ids)).get().await?;

    let listed: Vec<Value> = own
        .iter()
        .map(|workstation| {
            // The newest row of each Box: what the Workstation last reported for it.
            let mut seen = Vec::new();
            let reports: Vec<Value> = links
                .iter()
                .filter(|link| link.workstation_id == Some(workstation.id))
                .filter(|link| {
                    let first = !seen.contains(&link.box_id);
                    seen.push(link.box_id);
                    first
                })
                .map(|link| {
                    let record = records.iter().find(|record| record.id == link.box_id);
                    json!({
                        "box": record.map(|record| record.box_id().to_string()),
                        "machine": record.map(|record| record.machine.clone()),
                        "result": link.last_result,
                        "message": link.last_message,
                        "link_until": link.link_until.map(|at| at.to_string()),
                        "reported_at": link.reported_at.map(|at| at.to_string()),
                    })
                })
                .collect();
            json!({
                "id": workstation.workstation_id(),
                "name": workstation.name,
                "access": workstation.access,
                "hostname": workstation.hostname,
                "source_ip": workstation.source_ip,
                "created_at": workstation.created_at.to_string(),
                "last_used_at": workstation.last_used_at.map(|at| at.to_string()),
                "key_expired": workstation_keys::is_expired(workstation),
                "links": reports,
                "mcp": {
                    "token_created_at": workstation.mcp_token_created_at.map(|at| at.to_string()),
                    "token_last_used_at": workstation.mcp_token_last_used_at.map(|at| at.to_string()),
                    "token_expired": workstation_mcp::is_expired(workstation),
                    "launch": workstation.mcp_launch,
                    "box_limit": workstation.box_limit,
                },
            })
        })
        .collect();

    let rules: Vec<Value> = WorkstationRule::query()
        .filter(WorkstationRule::user_id.eq(user.id))
        .order_by(WorkstationRule::id.asc())
        .get()
        .await?
        .iter()
        .map(|rule| {
            json!({
                "id": rule.id,
                "scope": rule.scope,
                "subject": rule.subject,
                "workstation_id": rule.workstation_id,
            })
        })
        .collect();

    Ok(json!({ "list": listed, "rules": rules }))
}
