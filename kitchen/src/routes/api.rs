use laravel::http::middleware::{LimitBody, Throttle};
use laravel::prelude::*;

use crate::http::handlers::{box_github_token, github_webhook};

/// Routes a Box calls: no browser, no session, no CSRF token.
pub fn routes(route: &mut Router) {
    route
        .post("/github-token", box_github_token::store)
        .middleware(LimitBody::bytes(4096))
        .middleware(Throttle::per_minute(30));

    route.post("/github/webhook", github_webhook::store);

    route.fallback(async || laravel::abort(404));
}
