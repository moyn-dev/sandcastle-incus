use laravel::auth::Authenticated;
use laravel::prelude::*;

use crate::actions::github::GitHubSource;
use crate::actions::launch::LINK_KIND;
use crate::actions::reach::{self, TokenFrom};
use crate::actions::{t3_hub, t3_hub_rows};
use crate::http::handlers::t3_hub_links::back;
use crate::models::{BoxRecord, User};

/// "Link all my Boxes": links every Box of the person's they still reach, in the background, a
/// few at once, and each row fills in as its Box finishes (`t3_hub_rows::link_all`). Asks nothing
/// of Sandcastle or a Box before it answers.
pub async fn store(Authenticated(user): Authenticated<User>, session: Session) -> laravel::Result<Redirect> {
    let Some((hub, record)) = t3_hub::hub_of(&user).await? else {
        return Ok(back("Choose your T3 hub first.".to_owned()));
    };
    let own = BoxRecord::query()
        .filter(BoxRecord::user_id.eq(user.id) & BoxRecord::id.ne(record.id) & BoxRecord::kind.ne(LINK_KIND))
        .get()
        .await?;
    let mut spokes = Vec::new();
    for spoke in own {
        if reach::lost(&user, &spoke, TokenFrom::Request(GitHubSource::Session(&session)))
            .await?
            .is_none()
        {
            spokes.push(spoke);
        }
    }
    t3_hub_rows::link_all(user.id, record, spokes, hub.access).await?;

    Ok(Redirect::to("/t3-hub"))
}
