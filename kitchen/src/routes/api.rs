use laravel::auth::Authenticate;
use laravel::http::middleware::{LimitBody, Throttle};
use laravel::prelude::*;

use crate::http::guards::CliTokens;
use crate::http::handlers::{box_github_token, github_webhook};
use crate::http::handlers::{cli_jobs, cli_launches, cli_sign_in_polls, cli_sign_ins, cli_tokens};

/// Routes a Box calls: no browser, no session, no CSRF token.
pub fn routes(route: &mut Router) {
    route
        .post("/github-token", box_github_token::store)
        .middleware(LimitBody::bytes(4096))
        .middleware(Throttle::per_minute(30));

    route
        .post("/cli/sign-ins", cli_sign_ins::store)
        .middleware(LimitBody::bytes(4096))
        .middleware(Throttle::per_minute(10).bucket("cli-sign-ins"));
    route
        .post("/cli/sign-ins/poll", cli_sign_in_polls::store)
        .middleware(LimitBody::bytes(4096))
        .middleware(Throttle::per_minute(60).bucket("cli-sign-in-polls"));
    route.middleware(Authenticate::via::<CliTokens>()).group(|route| {
        route.delete("/cli/token", cli_tokens::destroy);
        route
            .post("/cli/launches", cli_launches::store)
            .middleware(LimitBody::bytes(4096));
        route.get("/cli/jobs/{job}", cli_jobs::show);
    });

    // GitHub sends no payload above 25 MB.
    route
        .post("/github/webhook", github_webhook::store)
        .middleware(LimitBody::bytes(25 * 1024 * 1024));

    route.fallback(async || laravel::abort(404));
}
