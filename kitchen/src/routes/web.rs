use laravel::http::middleware::{PreventRequestForgery, Throttle};
use laravel::prelude::*;

use crate::http::handlers::{
    archive_downloads, archive_sessions, archives, box_stops, boxes, cleanup, cleanup_mode, cleanup_runs,
    github_sign_in, home, jobs, launch, sign_out, simulated_sign_in,
};

pub fn routes(route: &mut Router) {
    route.get("/", home::show);

    route.get("/auth/github/redirect", github_sign_in::redirect);
    route.get("/auth/github/callback", github_sign_in::callback);
    route.post("/sign-out", sign_out::store);

    route.get("/jobs/{job}", jobs::show);

    route.delete("/boxes/{machine}", boxes::destroy);
    route.post("/boxes/{machine}/stop", box_stops::store);
    route.get("/archives/{archive}", archives::show);
    route.get("/archives/{archive}/download", archive_downloads::show);
    route.get("/archives/{archive}/sessions/{session}", archive_sessions::show);

    route.get("/cleanup", cleanup::show);
    route.put("/cleanup/mode", cleanup_mode::update);
    route.post("/cleanup/runs", cleanup_runs::store);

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
