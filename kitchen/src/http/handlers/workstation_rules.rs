//! A person's rules in Settings (ADR-0008, decision 6): which Workstation a repository, an owner
//! or everything else goes to. Every change reconciles the person's Boxes.

use laravel::auth::Authenticated;
use laravel::model::{create, update};
use laravel::prelude::*;
use laravel::validation::{DatabaseRules, Rule, Rules, ValidatesRequest, invalid};

use crate::actions::github::{self, Repository};
use crate::actions::workstation_links;
use crate::actions::workstations::RuleScope;
use crate::models::{User, Workstation, WorkstationRule};

#[laravel::input]
pub struct NewRule {
    scope: RuleScope,
    /// `owner/repo` for a repository, `owner` for an owner, nothing for everything else.
    subject: Option<String>,
    /// `None` is Don't link.
    workstation_id: Option<u64>,
}

#[laravel::input]
pub struct RuleTarget {
    workstation_id: Option<u64>,
}

/// The Workstation a rule names must be the person's own.
async fn own_workstation(request: &Request, rules: Rules) -> laravel::Result<Rules> {
    let user: User = request.user().await?.or_abort(401)?;
    Ok(rules.field(
        "workstation_id",
        [Rule::exists(Workstation::id)
            .filter(Workstation::user_id.eq(user.id))
            .message("Choose one of your Workstations, or Don't link.")],
    ))
}

impl ValidatesRequest for NewRule {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        own_workstation(request, rules).await
    }
}

impl ValidatesRequest for RuleTarget {
    async fn authorize(request: &Request) -> laravel::Result<bool> {
        request.authenticated().await
    }

    async fn rules(&self, request: &Request, rules: Rules) -> laravel::Result<Rules> {
        own_workstation(request, rules).await
    }
}

/// Adds a rule, or changes the one the person has for that subject. A repository rule keeps
/// GitHub's id for the repository, asked now with the person's token, so a rename still matches.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Valid(form): Valid<NewRule>,
) -> laravel::Result<Redirect> {
    let typed = form.subject.as_deref().unwrap_or_default().trim();
    let (subject, repository_id) = match form.scope {
        RuleScope::Repository => {
            let Ok(named) = typed.parse::<Repository>() else {
                invalid!(subject => "Name a repository as owner/name.");
            };
            let token = github::token(&session, &user)?;
            let Some((resolved, _)) = github::resolve(&token, &named).await? else {
                invalid!(subject => format!("{named} was not found, or you cannot read it."));
            };
            (resolved.repository().to_string().to_lowercase(), Some(resolved.id()))
        }
        RuleScope::Owner => {
            let valid = !typed.is_empty() && typed.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
            if !valid {
                invalid!(subject => "Name an owner: a GitHub user or organization.");
            }
            (typed.to_lowercase(), None)
        }
        RuleScope::EverythingElse => (String::new(), None),
    };

    let existing = WorkstationRule::first_where(
        WorkstationRule::user_id.eq(user.id)
            & WorkstationRule::scope.eq(form.scope)
            & WorkstationRule::subject.eq(subject.as_str()),
    )
    .await?;
    match existing {
        Some(mut rule) => {
            update!(rule {
                repository_id: repository_id,
                workstation_id: form.workstation_id,
            })
            .await?;
        }
        None => {
            create!(WorkstationRule {
                user_id: user.id,
                scope: form.scope,
                subject: &subject,
                repository_id: repository_id,
                workstation_id: form.workstation_id,
            })
            .await?;
        }
    }
    reconcile(&user).await;

    Ok(Redirect::to("/settings").with("status", "The rule is saved."))
}

/// Points a rule at another of the person's Workstations, or at Don't link.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    Params(rule): Params<u64>,
    Valid(form): Valid<RuleTarget>,
) -> laravel::Result<Redirect> {
    let mut rule = own(&user, rule).await?;
    update!(rule {
        workstation_id: form.workstation_id
    })
    .await?;
    reconcile(&user).await;

    Ok(Redirect::to("/settings").with("status", "The rule is changed."))
}

pub async fn destroy(Authenticated(user): Authenticated<User>, Params(rule): Params<u64>) -> laravel::Result<Redirect> {
    let rule = own(&user, rule).await?;
    WorkstationRule::query()
        .filter(WorkstationRule::id.eq(rule.id))
        .delete()
        .await?;
    reconcile(&user).await;

    Ok(Redirect::to("/settings").with("status", "The rule is deleted."))
}

async fn own(user: &User, id: u64) -> laravel::Result<WorkstationRule> {
    WorkstationRule::first_where(WorkstationRule::id.eq(id) & WorkstationRule::user_id.eq(user.id))
        .await?
        .or_abort(404)
}

/// A reconcile that cannot run now is logged: the sweep comes back to it.
async fn reconcile(user: &User) {
    if let Err(error) = workstation_links::reconcile_person(user).await {
        tracing::warn!(user = user.id, %error, "a changed rule was not reconciled yet; the sweep tries again");
    }
}
