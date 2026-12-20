use laravel::auth::Authenticated;
use laravel::prelude::*;
use serde_json::json;

use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::actions::jobs::Start;
use crate::actions::launch;
use crate::actions::owners;
use crate::http::cli_json;
use crate::models::{KitchenPolicy, User};

/// `sc kitchen image rebuild <owner/repo>`: a Kitchen admin rebuilds the repository's Dockerfile
/// image for the key its default branch has now. The answer is the job; its log is the job's.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    Params((owner, repo)): Params<(String, String)>,
    request: Request,
) -> laravel::Result<Response> {
    if !user.can(KitchenPolicy::administer, ()).await? {
        return Err(laravel::abort_with(
            403,
            "Only a Kitchen admin may rebuild a repository's Dockerfile image.",
        ));
    }
    let named: Repository = format!("{owner}/{repo}").parse().map_err(|_| laravel::abort(404))?;
    if !owners::admits(named.owner()) {
        return Err(laravel::abort(404));
    }
    let token = cli_json::token(&request).await?;
    let github = cli_json::source(&token).token(&user).await?;
    let Some((repository, access)) = github::resolve(&github, &named).await? else {
        return Err(laravel::abort(404));
    };
    if access == RepositoryAccess::None || !owners::admits(repository.repository().owner()) {
        return Err(laravel::abort(404));
    }

    Ok(match launch::start_rebuild(&user, &github, &repository).await? {
        Start::Started(job) => (
            StatusCode::ACCEPTED,
            Json(json!({ "job": job.id, "kind": "rebuild", "repository": repository.repository().to_string() })),
        )
            .into_response(),
        Start::Busy(job) => (
            StatusCode::CONFLICT,
            Json(json!({
                "error": format!("A rebuild of {} runs already: job {}.", repository.repository(), job.id),
                "job": job.id,
            })),
        )
            .into_response(),
    })
}
