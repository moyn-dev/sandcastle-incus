use laravel::auth::Authenticated;
use laravel::model::update;
use laravel::prelude::*;
use laravel::time::Timestamp;

use crate::actions::agent_sessions::explorer;
use crate::actions::github::GitHubSource;
use crate::models::User;

#[laravel::input]
#[validate(authenticated)]
pub struct Rating {
    /// 1 to 5 stars, or none to take the rating back.
    #[validate(min_value(1), max_value(5))]
    pub rating: Option<i64>,
    #[validate(max_length(10000))]
    pub notes: Option<String>,
}

/// A person rates a session and notes why (#436). Anyone who may open the session may.
pub async fn update(
    Authenticated(user): Authenticated<User>,
    session: Session,
    Params(id): Params<u64>,
    Valid(rating): Valid<Rating>,
) -> laravel::Result<Redirect> {
    let (mut agent_session, _, _) = explorer::open(GitHubSource::Session(&session), &user, id).await?;
    update!(agent_session {
        rating: rating.rating,
        notes: rating.notes,
        rated_by: Some(user.id),
        rated_at: Some(Timestamp::from(laravel::now())),
    })
    .await?;

    Ok(Redirect::to(format!("/stats/sessions/{id}")).status(303))
}
