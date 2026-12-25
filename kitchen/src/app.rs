use laravel::foundation::ApplicationBuilder;
use laravel::http::middleware::TrimStrings;
use laravel::time::ToSpan;
use laravel::{Application, inertia, model};
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{DefaultPredicate, NotForContentType, Predicate};

use crate::actions::github::GitHubTokenNeeded;
use crate::actions::links::web::Fetcher;
use crate::actions::{attention, pull_refresh, warnings};
use crate::config::attention::Attention;
use crate::config::github::GitHub;
use crate::config::links::Links;
use crate::config::pull_refresh::PullRefresh;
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
        // The client for article previews (#613): one for the application, with its guard.
        .with_services(|app| {
            app.singleton(async |app| Ok(Fetcher::new(app.config().section::<Links>())));
        })
        // At boot, so the addresses it refuses are logged at start.
        .booted(async |app| {
            app.resolve::<Fetcher>().await?;
            Ok(())
        })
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
            // The pull request status of running Boxes, asked with each launcher's own token as a
            // card of theirs asks (#554), so the warnings above see a failing pull request with no
            // page open. `KITCHEN_PULL_REFRESH=false` turns it off; the tick reads it too.
            ticks
                .every(10.seconds(), pull_refresh::tick)
                .name("pull-refresh")
                .jitter(2.seconds())
                .when(|host| host.is_server() && laravel::config().section::<PullRefresh>().on);
        })
        .with_middleware(|middleware, _| {
            // The deployed Kitchen listens on loopback behind the Machine's sidecar forwarder (or a
            // Machine Tunnel's connector), which says in `X-Forwarded-*` who called and that the
            // call was HTTPS.
            middleware.trust_proxies(["127.0.0.0/8", "::1/128"]);
            middleware.web(|web| {
                web.append(inertia::middleware(HandleInertiaRequests));
                // Pages and JSON go out with gzip or brotli when the browser takes them (#567),
                // compressed first in the group so that it gets the page Inertia rendered. The
                // default predicate leaves out small bodies, images and event streams; an archive
                // is compressed already.
                web.prepend(laravel::http::layer(CompressionLayer::new().compress_when(
                    DefaultPredicate::new().and(NotForContentType::const_new("application/zstd")),
                )));
            });
            // A Repository secret or jot token is kept as it was typed; X's key is trimmed by its own
            // parser (ADR-0010).
            middleware.replace(TrimStrings::except(["value", "bearer_token"]));
        })
        .with_errors(|errors, _| {
            errors.render(|_: &GitHubTokenNeeded, request, _| {
                cli_json::needs_github(request).or_else(|| github_sign_in::reauthorize(request))
            });
            errors.respond(cli_json::shaped);
            // A Repository secret, jot token or X key never goes back to the browser, not even as old
            // input.
            errors.dont_flash(["value", "bearer_token"]);
        })
}

pub fn create() -> Application {
    configure().create()
}
