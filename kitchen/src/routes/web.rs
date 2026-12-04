use laravel::http::middleware::{PreventRequestForgery, Throttle, Timeout};
use laravel::prelude::*;

use crate::http::handlers::{
    archive_downloads, archive_sessions, archives, box_stops, boxes, fallback, github_sign_in, go, home, jobs, launch,
    pull_launch, repository_launch, repository_secrets, sign_out, simulated_sign_in,
};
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

    route.delete("/boxes/{machine}", boxes::destroy);
    route.post("/boxes/{machine}/stop", box_stops::store);
    route.get("/archives/{archive}", archives::show);
    route.get("/archives/{archive}/download", archive_downloads::show);
    route.get("/archives/{archive}/sessions/{session}", archive_sessions::show);

    route.get("/{owner}/{repo}/issues/{number}", launch::show);
    route.post("/{owner}/{repo}/issues/{number}", launch::store);

    route.get("/go", go::show);
    route.get("/{owner}/{repo}/pull/{number}", pull_launch::show);
    route.post("/{owner}/{repo}/pull/{number}", pull_launch::store);
    route.get("/{owner}/{repo}", repository_launch::show);
    route.post("/{owner}/{repo}", repository_launch::store);

    route.get("/{owner}/{repo}/secrets", repository_secrets::index);
    route.post("/{owner}/{repo}/secrets", repository_secrets::store);
    route.delete("/{owner}/{repo}/secrets/{name}", repository_secrets::destroy);

    route
        .fallback(fallback::show)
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
