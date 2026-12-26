use laravel::auth::Auth;
use laravel::config::Section;
use laravel::prelude::*;
use laravel::time::{Timestamp, ToSpan};
use subtle::ConstantTimeEq;

use crate::actions::github::{self, Repository, RepositoryAccess, SimulatedPerson};
use crate::config::github::GitHub;
use crate::http::handlers::{cli_approval, github_sign_in};
use crate::models::User;

/// Who to sign in as, and what simulated GitHub says about them. Lists are comma-separated:
/// `read`, `write` and `admin` hold `owner/name`, `issues`, `pulls`, `forks`, `closed` and `merged` hold
/// `owner/name#number`. A fork is a pull request whose head branch is in another repository.
/// `kitchen_setup` is the text of the `kitchen-setup.toml` every repository the person can read
/// has. `unreviewed` holds `owner/name`: a repository whose default branch takes a push without a
/// reviewed pull request, so its `kitchen-setup.toml` approves no grant.
/// `ids` holds `owner/name=number`: the GitHub id of a repository, which otherwise follows from its
/// name. A new name with an old id is a renamed repository; an old name with a new id is a new
/// repository under that name.
/// `created` holds `owner/name=time`: when GitHub says the repository was created, as an RFC 3339
/// time such as `2026-09-01T00:00:00Z`. Without it the repository is older than every secret.
/// `closed` and `merged` say where an issue or pull request stands; the rest are open.
/// `drafts`, `failing`, `pending`, `approved`, `changes_requested` and `conflicts` hold
/// `owner/name#number` and say where a pull request stands (#419): the rest are ready, their checks
/// passed, they wait for a review and merge cleanly. `heads` holds `owner/name#number=branch`, a
/// pull request's head branch, which is `simulated/<number>` without it; an issue's Box finds the
/// pull request opened from its branch by it. Each of these makes the number a pull request.
/// `read` is read-only: the person may push only to what `write` or `admin` names. The highest of
/// the three counts for a repository.
/// `member` also tells simulated GitHub whether the login is a member from now on: `false` is how
/// a person leaves the organization, and what the Kitchen then hears when it asks about them.
/// `uninstalled` holds owners where the Kitchen's GitHub App is not installed; it is on every other
/// one. A launcher-mode Box's own token pushes only where the App is (#407).
/// `forked` holds `owner/name=upstream/name`: `owner/name` is a fork of `upstream/name`. A
/// read-only launcher-mode Box pushes to its launcher's fork of its repository (#458).
/// `private` holds `owner/name`: a repository that is private; every other one is public.
/// `empty` holds `owner/name`: a repository with no branch and no tag; every other one has
/// `main` (ADR-0008, decision 28).
/// `token_minutes` (1 to 480) is how long the simulated sign-in's token lives, eight hours
/// without it: a short one makes a launcher-mode grant due for a refresh (#409).
#[laravel::input]
pub struct SimulatedSignIn {
    token: String,
    login: String,
    member: Option<bool>,
    read: Option<String>,
    write: Option<String>,
    admin: Option<String>,
    issues: Option<String>,
    pulls: Option<String>,
    forks: Option<String>,
    kitchen_setup: Option<String>,
    unreviewed: Option<String>,
    closed: Option<String>,
    merged: Option<String>,
    drafts: Option<String>,
    failing: Option<String>,
    pending: Option<String>,
    approved: Option<String>,
    changes_requested: Option<String>,
    conflicts: Option<String>,
    heads: Option<String>,
    ids: Option<String>,
    created: Option<String>,
    uninstalled: Option<String>,
    forked: Option<String>,
    private: Option<String>,
    empty: Option<String>,
    /// A CLI sign-in to approve as this person once they are signed in.
    cli_code: Option<String>,
    token_minutes: Option<i64>,
}

/// Signs a caller in as a named GitHub login without GitHub, given the shared simulate token.
/// The route exists only when `KITCHEN_SIMULATE_GITHUB_TOKEN` is set.
pub async fn store(
    auth: Auth<User>,
    session: Session,
    github: Section<GitHub>,
    request: Request,
) -> laravel::Result<Response> {
    let input: SimulatedSignIn = request.parse()?;
    let Some(expected) = &github.simulate_token else {
        return Err(laravel::abort(404));
    };
    if !bool::from(input.token.as_bytes().ct_eq(expected.as_bytes())) {
        return Err(laravel::abort_with(403, "The simulate token is wrong."));
    }

    let person = simulated_person(&input).map_err(|message| laravel::abort_with(422, message))?;
    let mut token = person.token()?;
    if let Some(minutes) = input.token_minutes {
        if !(1..=480).contains(&minutes) {
            return Err(laravel::abort_with(422, "token_minutes is from 1 to 480."));
        }
        token.expires_at = Some(Timestamp::from(laravel::now()) + minutes.minutes());
    }
    github::set_simulated_member(&person.login, person.member).await?;
    github::remember_simulated(&person).await?;

    let signed_in = github_sign_in::finish(auth.clone(), session.clone(), &person.person(), token).await?;
    match &input.cli_code {
        Some(code) if signed_in.status().is_redirection() => {
            cli_approval::approve_as(&auth, &session, person.id(), code).await
        }
        _ => Ok(signed_in),
    }
}

fn simulated_person(input: &SimulatedSignIn) -> Result<SimulatedPerson, String> {
    let login = input.login.trim().to_ascii_lowercase();
    if !valid_login(&login) {
        return Err(format!("{:?} is not a GitHub login.", input.login));
    }

    let mut person = SimulatedPerson {
        login,
        member: input.member.unwrap_or(true),
        kitchen_setup: input.kitchen_setup.clone(),
        ..SimulatedPerson::default()
    };
    for (list, names) in [
        (&input.unreviewed, &mut person.unreviewed),
        (&input.private, &mut person.private),
        (&input.empty, &mut person.empty),
    ] {
        for name in items(list) {
            names.insert(name.parse().map_err(|error| format!("{error}"))?);
        }
    }
    for owner in items(&input.uninstalled) {
        if !valid_login(&owner.to_ascii_lowercase()) {
            return Err(format!("{owner:?} is not a GitHub owner."));
        }
        person.uninstalled.insert(owner.to_ascii_lowercase());
    }
    for (list, access) in [
        (&input.read, RepositoryAccess::Read),
        (&input.write, RepositoryAccess::Write),
        (&input.admin, RepositoryAccess::Admin),
    ] {
        for name in items(list) {
            let repository: Repository = name.parse().map_err(|error| format!("{error}"))?;
            let held = person.repositories.entry(repository).or_insert(access);
            *held = (*held).max(access);
        }
    }
    for (list, numbers) in [
        (&input.issues, &mut person.issues),
        (&input.pulls, &mut person.pulls),
        (&input.forks, &mut person.forks),
        (&input.closed, &mut person.closed),
        (&input.merged, &mut person.merged),
        (&input.drafts, &mut person.drafts),
        (&input.failing, &mut person.failing),
        (&input.pending, &mut person.pending),
        (&input.approved, &mut person.approved),
        (&input.changes_requested, &mut person.changes_requested),
        (&input.conflicts, &mut person.conflicts),
    ] {
        for item in items(list) {
            let parsed = item
                .split_once('#')
                .and_then(|(name, number)| Some((name.parse::<Repository>().ok()?, number.parse::<u64>().ok()?)));
            let Some(numbered) = parsed else {
                return Err(format!("{item:?} is not of the form owner/name#number."));
            };
            numbers.insert(numbered);
        }
    }

    for item in items(&input.heads) {
        let parsed = item.split_once('=').and_then(|(pull, branch)| {
            let (name, number) = pull.split_once('#')?;
            Some((name.parse::<Repository>().ok()?, number.parse::<u64>().ok()?, branch))
        });
        let Some((repository, number, branch)) = parsed.filter(|(_, _, branch)| !branch.is_empty()) else {
            return Err(format!("{item:?} is not of the form owner/name#number=branch."));
        };
        person.heads.insert((repository, number, branch.to_owned()));
    }

    for item in items(&input.ids) {
        let parsed = item
            .split_once('=')
            .and_then(|(name, id)| Some((name.parse::<Repository>().ok()?, id.parse::<u64>().ok()?)));
        let Some((repository, id)) = parsed else {
            return Err(format!("{item:?} is not of the form owner/name=number."));
        };
        person.repository_ids.insert(repository, id);
    }

    for item in items(&input.forked) {
        let parsed = item.split_once('=').and_then(|(fork, upstream)| {
            Some((fork.parse::<Repository>().ok()?, upstream.parse::<Repository>().ok()?))
        });
        let Some((fork, upstream)) = parsed else {
            return Err(format!("{item:?} is not of the form owner/name=upstream/name."));
        };
        person.forked.insert(fork, upstream);
    }

    for item in items(&input.created) {
        let parsed = item
            .split_once('=')
            .and_then(|(name, at)| Some((name.parse::<Repository>().ok()?, at.parse::<Timestamp>().ok()?)));
        let Some((repository, created_at)) = parsed else {
            return Err(format!("{item:?} is not of the form owner/name=time."));
        };
        person.repository_created.insert(repository, created_at);
    }

    person.pulls.extend(person.forks.iter().cloned());
    for marked in [
        &person.drafts,
        &person.failing,
        &person.pending,
        &person.approved,
        &person.changes_requested,
        &person.conflicts,
    ] {
        person.pulls.extend(marked.iter().cloned());
    }
    person.pulls.extend(
        person
            .heads
            .iter()
            .map(|(repository, number, _)| (repository.clone(), *number)),
    );

    Ok(person)
}

fn items(list: &Option<String>) -> impl Iterator<Item = &str> {
    list.iter()
        .flat_map(|list| list.split(','))
        .map(str::trim)
        .filter(|item| !item.is_empty())
}

/// GitHub's rule: up to 39 letters, digits and single hyphens, not at either end.
fn valid_login(login: &str) -> bool {
    (1..=39).contains(&login.len())
        && !login.starts_with('-')
        && !login.ends_with('-')
        && !login.contains("--")
        && login.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}
