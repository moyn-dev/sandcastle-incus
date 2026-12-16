use laravel::auth::Authenticated;
use laravel::config::Section;
use laravel::prelude::*;

use crate::actions::box_list::{self, View};
use crate::actions::visibility::Viewer;
use crate::config::herdr::Herdr;
use crate::http::cli_json;
use crate::http::handlers::box_list::{BoxListQuery, listing};
use crate::models::User;

/// `sc box list`: the Boxes of one view, as the Box list page shows them.
pub async fn index(
    Authenticated(user): Authenticated<User>,
    Query(query): Query<BoxListQuery>,
    herdr: Section<Herdr>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let view = View::of(query.view.as_deref());
    let listing = listing(cli_json::source(&token), &user, view, herdr.links, true).await?;

    Ok(Json(listing).into_response())
}

/// `sc box show` and `sc box log`: one Box, its launch job and the pairing links the person asked for.
pub async fn show(
    Authenticated(user): Authenticated<User>,
    Params(machine): Params<String>,
    herdr: Section<Herdr>,
    request: Request,
) -> laravel::Result<Response> {
    let token = cli_json::token(&request).await?;
    let mut viewer = Viewer::new(cli_json::source(&token), &user);
    let shown = box_list::shown(&mut viewer, &machine, herdr.links).await?;

    Ok(Json(shown).into_response())
}
