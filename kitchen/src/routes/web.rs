use laravel::http::middleware::{PreventRequestForgery, Throttle, Timeout};
use laravel::prelude::*;

use crate::http::handlers::box_sessions;
use crate::http::handlers::{github_sign_in, home, jobs, launch, sign_out, simulated_sign_in};
use crate::http::handlers::{terminal, terminal_socket};

pub fn routes(route: &mut Router) {
    route.get("/", home::show);

    route.get("/auth/github/redirect", github_sign_in::redirect);
    route.get("/auth/github/callback", github_sign_in::callback);
    route.post("/sign-out", sign_out::store);

    route.get("/jobs/{job}", jobs::show);

    route.get("/boxes/{machine}/terminal", terminal::show);
    // A terminal stays open for hours: the request timeout is not for it.
    route
        .get("/boxes/{machine}/terminal/socket", terminal_socket::show)
        .middleware(Timeout::none());

    // GitHub, `sc ls` and `sc connect` each have their own limit, which together exceed 30 seconds.
    route
        .get("/boxes/{machine}/sessions", box_sessions::index)
        .middleware(Timeout::after(75.seconds()));
    route
        .get("/boxes/{machine}/sessions/{session}", box_sessions::show)
        .middleware(Timeout::after(75.seconds()));

    route.get("/{owner}/{repo}/issues/{number}", launch::show);
    route.post("/{owner}/{repo}/issues/{number}", launch::store);

    route
        .fallback(async || laravel::abort(404))
        .without_middleware::<PreventRequestForgery>();
}

/// Registered only in simulated-GitHub mode. A test or e2e script posts here with the shared
/// token and no CSRF token.
pub fn simulated_github(route: &mut Router) {
    route
        .post("/auth/simulate", simulated_sign_in::store)
        .without_middleware::<PreventRequestForgery>()
        .middleware(Throttle::per_minute(30));
}
