use laravel::foundation::ApplicationBuilder;
use laravel::http::middleware::TrimStrings;
use laravel::time::ToSpan;
use laravel::{Application, inertia, model};

use crate::actions::github::GitHubTokenNeeded;
use crate::actions::{attention, pull_status, warnings};
use crate::config::attention::Attention;
use crate::config::github::GitHub;
use crate::http::cli_json;
use crate::http::handlers::github_sign_in;
use crate::http::middleware::HandleInertiaRequests;
use crate::models::User;
use crate::routes;

laravel::db::migrations!(fn migrations = "database/migrations");

pub fn configure() -> ApplicationBuilder {
    Application::configure()
        .with_config(|config, env| {
            if env.get::<String>("APP_NAME").is_none() {
                config.app.name = "Kitchen".to_owned();
            }
        })
        .with_migrations(migrations())
        .with_schema(laravel::db::schema!("database/schema"))
        .with_auth(|auth, _| {
            auth.session::<model::Users<User>>();
        })
        .with_routing(|routing, config| {
            routing
                .web(routes::web::routes)
                .api(routes::api::routes)
                .routes(routes::api::mcp)
                .routes(routes::probes::routes)
                .health("/up");

            if config.section::<GitHub>().simulate_token.is_some() {
                routing.web(routes::web::simulated_github);
            }
        })
        .with_ticks(|ticks, _| {
            // In the server alone: the worker runs Launches, and one reader keeps the cache.
            ticks
                .every(15.seconds(), attention::refresh)
                .name("t3-attention")
                .jitter(3.seconds())
                .immediately()
                .when(|host| host.is_server() && laravel::config().section::<Attention>().tick);
            // The one writer of the warnings (#551), from the caches the tick above and the
            // samplers fill.
            ticks
                .every(15.seconds(), warnings::tick)
                .name("warnings")
                .jitter(3.seconds())
                .when(|host| host.is_server() && laravel::config().section::<Attention>().tick);
            // Keeps each running Box's pull request status current without an open Dashboard
            // (#551), with its launcher's token; the Warnings page and its count read it.
            ticks
                .every(pull_status::REFRESH_SECONDS.seconds(), pull_status::refresh_running)
                .name("pull-statuses")
                .jitter(10.seconds())
                .when(|host| host.is_server() && laravel::config().section::<Attention>().tick);
        })
        .with_middleware(|middleware, _| {
            // The deployed Kitchen listens on loopback behind the Machine's sidecar forwarder (or a
            // Machine Tunnel's connector), which says in `X-Forwarded-*` who called and that the
            // call was HTTPS.
            middleware.trust_proxies(["127.0.0.0/8", "::1/128"]);
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
            });
            // A Repository secret or jot token is kept as it was typed.
            middleware.replace(TrimStrings::except(["value"]));
        })
        .with_errors(|errors, _| {
            errors.render(|_: &GitHubTokenNeeded, request, _| {
                cli_json::needs_github(request).or_else(|| github_sign_in::reauthorize(request))
            });
            errors.respond(cli_json::shaped);
            // A Repository secret or jot token never goes back to the browser, not even as old input.
            errors.dont_flash(["value"]);
        })
}

pub fn create() -> Application {
    configure().create()
}
