use laravel::http::middleware::{PreventRequestForgery, Throttle};
use laravel::prelude::*;

use crate::http::handlers::{github_sign_in, home, jobs, launch, repository_secrets, sign_out, simulated_sign_in};

pub fn routes(route: &mut Router) {
    route.get("/", home::show);

    route.get("/auth/github/redirect", github_sign_in::redirect);
    route.get("/auth/github/callback", github_sign_in::callback);
    route.post("/sign-out", sign_out::store);

    route.get("/jobs/{job}", jobs::show);
    route.get("/{owner}/{repo}/issues/{number}", launch::show);
    route.post("/{owner}/{repo}/issues/{number}", launch::store);

    route.get("/{owner}/{repo}/secrets", repository_secrets::index);
    route.post("/{owner}/{repo}/secrets", repository_secrets::store);
    route.delete("/{owner}/{repo}/secrets/{name}", repository_secrets::destroy);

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
