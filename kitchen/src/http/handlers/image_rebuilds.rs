use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::{self, Repository, RepositoryAccess};
use crate::actions::jobs::Start;
use crate::actions::launch;
use crate::actions::owners;
use crate::http::handlers::jobs as job_pages;
use crate::models::{KitchenPolicy, User};

/// The job page's Rebuild button (#472): a Kitchen admin rebuilds the repository's Dockerfile
/// image with their session's GitHub token, as `sc kitchen image rebuild` does. The answer is the
/// rebuild's job page, or the page of the build that runs already.
pub async fn store(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params((owner, repo)): Params<(String, String)>,
) -> laravel::Result<Response> {
    user.authorize(KitchenPolicy::administer, ()).await?;
    let named: Repository = format!("{owner}/{repo}").parse().map_err(|_| laravel::abort(404))?;
    if !owners::admits(named.owner()) {
        return Err(laravel::abort(404));
    }
    let token = github::token(&session, &user)?;
    let Some((repository, access)) = github::resolve(&token, &named).await? else {
        return Err(laravel::abort(404));
    };
    if access == RepositoryAccess::None || !owners::admits(repository.repository().owner()) {
        return Err(laravel::abort(404));
    }

    Ok(match launch::start_rebuild(&user, &token, &repository).await? {
        Start::Started(job) => redirect!(job_pages::show, job.id)
            .with(
                "status",
                format!(
                    "A rebuild of {}'s Dockerfile image was started.",
                    repository.repository()
                ),
            )
            .into_response(),
        Start::Busy(job) => redirect!(job_pages::show, job.id)
            .with(
                "status",
                format!(
                    "A build of {}'s Dockerfile image runs already.",
                    repository.repository()
                ),
            )
            .into_response(),
    })
}
