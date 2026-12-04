use laravel::http::middleware::{PreventRequestForgery, Throttle};
use laravel::prelude::*;

use crate::http::handlers::{
    fallback, github_app, github_app_setup, github_sign_in, go, home, jobs, launch, pull_launch, repository_launch,
    sign_out, simulated_sign_in,
};

pub fn routes(route: &mut Router) {
    route.get("/", home::show);

    route.get("/auth/github/redirect", github_sign_in::redirect);
    route.get("/auth/github/callback", github_sign_in::callback);
    route.post("/sign-out", sign_out::store);

    route.get("/jobs/{job}", jobs::show);
    route.get("/{owner}/{repo}/issues/{number}", launch::show);
    route.post("/{owner}/{repo}/issues/{number}", launch::store);

    route.get("/go", go::show);

    // The Kitchen's own GitHub App. Fixed first segments, so `/{owner}/{repo}` does not take them.
    route
        .get("/setup/github-app", github_app_setup::show)
        .middleware(Throttle::per_minute(30));
    route.get("/setup/github-app/callback", github_app_setup::callback);
    route.get("/admin/github-app", github_app::show);

    route.get("/{owner}/{repo}/pull/{number}", pull_launch::show);
    route.post("/{owner}/{repo}/pull/{number}", pull_launch::store);
    route.get("/{owner}/{repo}", repository_launch::show);
    route.post("/{owner}/{repo}", repository_launch::store);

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
