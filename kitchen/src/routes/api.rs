use laravel::auth::Authenticate;
use laravel::http::middleware::{LimitBody, Throttle, Timeout};
use laravel::prelude::*;

use crate::http::guards::{CliTokens, WorkstationKeys};
use crate::http::handlers::{
    box_changes, box_github_grants, box_github_token, box_launch_history, box_t3, github_webhook, link_reads, tools,
};
use crate::http::handlers::{
    cli_archive_downloads, cli_archive_sessions, cli_archives, cli_box_deletes, cli_box_pairings, cli_box_sessions,
    cli_box_stops, cli_boxes, cli_cleanup, cli_cleanup_box_runs, cli_cleanup_mode, cli_cleanup_runs,
    cli_dockerfile_rebuilds, cli_github_app, cli_job_list, cli_jobs, cli_jot, cli_launches, cli_links, cli_me,
    cli_own_tokens, cli_repository_secrets, cli_sign_in_polls, cli_sign_ins, cli_token_revocations, cli_tokens,
};
use crate::http::handlers::{
    workstation_boxes, workstation_pairings, workstation_reports, workstation_sign_up_polls, workstation_sign_ups,
};

/// What a request `sc` sends with a small body, or none, may carry.
const SMALL_BODY: usize = 4096;

/// Routes a Box calls: no browser, no session, no CSRF token.
pub fn routes(route: &mut Router) {
    route
        .post("/github-token", box_github_token::store)
        .middleware(LimitBody::bytes(4096))
        .middleware(Throttle::per_minute(30));
    route
        .post("/github-token/grants", box_github_grants::store)
        .middleware(LimitBody::bytes(4096))
        .middleware(Throttle::per_minute(30));

    // A Link Box reads its source (#613). Its own bucket: the limits of X's posts are per Box.
    route
        .post("/link/read", link_reads::store)
        .middleware(LimitBody::bytes(4096))
        .middleware(Timeout::after(45.seconds()))
        .middleware(Throttle::per_minute(30).bucket("link-reads"));

    route
        .post("/cli/sign-ins", cli_sign_ins::store)
        .middleware(LimitBody::bytes(SMALL_BODY))
        .middleware(Throttle::per_minute(10).bucket("cli-sign-ins"));
    route
        .post("/cli/sign-ins/poll", cli_sign_in_polls::store)
        .middleware(LimitBody::bytes(SMALL_BODY))
        .middleware(Throttle::per_minute(60).bucket("cli-sign-in-polls"));
    // Signing out needs the token and nothing else, so it is outside the guard: a person whose
    // membership cannot be asked about now, or who left, still ends their own token.
    route
        .delete("/cli/token", cli_tokens::destroy)
        .middleware(LimitBody::bytes(SMALL_BODY));
    route.middleware(Authenticate::via::<CliTokens>()).group(|route| {
        route
            .post("/cli/launches", cli_launches::store)
            // A link's final prompt may hold 20,000 characters, escaped in JSON.
            .middleware(LimitBody::bytes(128 * 1024));
        route
            .post("/cli/links", cli_links::store)
            .middleware(LimitBody::bytes(SMALL_BODY))
            .middleware(Throttle::per_minute(20).bucket("link-previews"))
            // Reading the link and its summary's wait, under sc's 60 seconds.
            .middleware(Timeout::after(50.seconds()));
        route.get("/cli/jobs", cli_job_list::index);
        route.get("/cli/jobs/{job}", cli_jobs::show);
        route.get("/cli/me", cli_me::show);
        route.get("/cli/jot", cli_jot::show);
        route.get("/cli/tools", tools::cli_index);
        // Allow a 4096-character token even if JSON escapes each character.
        route
            .put("/cli/jot", cli_jot::update)
            .middleware(LimitBody::bytes(32 * 1024));
        route
            .delete("/cli/jot", cli_jot::destroy)
            .middleware(LimitBody::bytes(SMALL_BODY));
        cli_boxes(route);
        cli_archives(route);
        cli_repository_secrets(route);
        cli_cleanup(route);
        route.get("/cli/admin/github-app", cli_github_app::show);
        cli_own_tokens(route);
    });

    workstations(route);

    // GitHub sends no payload above 25 MB.
    route
        .post("/github/webhook", github_webhook::store)
        .middleware(LimitBody::bytes(25 * 1024 * 1024));

    route.fallback(async || laravel::abort(404));
}

/// A Workstation's service (ADR-0009). The sign-up takes no credential; everything else takes the
/// Workstation key, and the key is taken nowhere else.
fn workstations(route: &mut Router) {
    route
        .post("/workstation/sign-ups", workstation_sign_ups::store)
        .middleware(LimitBody::bytes(SMALL_BODY))
        .middleware(Throttle::per_minute(10).bucket("workstation-sign-ups"));
    route
        .post("/workstation/sign-ups/poll", workstation_sign_up_polls::store)
        .middleware(LimitBody::bytes(SMALL_BODY))
        .middleware(Throttle::per_minute(60).bucket("workstation-sign-up-polls"));
    route.middleware(Authenticate::via::<WorkstationKeys>()).group(|route| {
        // The list holds up to 50 seconds.
        route
            .get("/workstation/boxes", workstation_boxes::index)
            .middleware(Timeout::after(60.seconds()));
        // A fresh `sc ls`, a thread read, the switch and the mint, each with its own limit: at most
        // 285 s of `sc`. The request outlives them and ends before the Box lock's 360 s lease, so it
        // is never dropped between a minted code and its recorded row.
        route
            .post("/workstation/boxes/{box}/pairing", workstation_pairings::store)
            .middleware(LimitBody::bytes(SMALL_BODY))
            .middleware(Timeout::after(330.seconds()));
        // 60 reports a minute per Workstation, counted in the handler.
        route
            .post("/workstation/reports", workstation_reports::store)
            .middleware(LimitBody::bytes(SMALL_BODY));
    });
}

fn cli_own_tokens(route: &mut Router) {
    route.get("/cli/tokens", cli_own_tokens::index);
    route
        .delete("/cli/tokens/{token}", cli_own_tokens::destroy)
        .middleware(LimitBody::bytes(SMALL_BODY));
    route
        .post("/cli/admin/revocations", cli_token_revocations::store)
        .middleware(LimitBody::bytes(SMALL_BODY));
}

fn cli_boxes(route: &mut Router) {
    route.get("/cli/boxes", cli_boxes::index);
    route.get("/cli/boxes/{box}", cli_boxes::show);
    route.get("/cli/boxes/{box}/t3", box_t3::cli_show);
    route.get("/cli/boxes/{box}/changes", box_changes::cli_show);
    route.get("/cli/boxes/{box}/history", box_launch_history::cli_index);
    route
        .delete("/cli/boxes/{box}/t3/sessions/{id}", box_t3::cli_disconnect)
        .middleware(LimitBody::bytes(SMALL_BODY));
    route
        .delete("/cli/boxes/{box}", cli_box_deletes::destroy)
        .middleware(LimitBody::bytes(SMALL_BODY));
    route
        .post("/cli/boxes/{box}/stop", cli_box_stops::store)
        .middleware(LimitBody::bytes(SMALL_BODY));
    route
        .post("/cli/boxes/{box}/pairing", cli_box_pairings::store)
        .middleware(LimitBody::bytes(SMALL_BODY))
        .middleware(Timeout::after(3.minutes()))
        .middleware(Throttle::per_minute(10).bucket("cli-pairings"));

    // As on the web: GitHub, `sc ls` and `sc connect` each have their own limit.
    route
        .get("/cli/boxes/{box}/sessions", cli_box_sessions::index)
        .middleware(Timeout::after(75.seconds()));
    route
        .get("/cli/boxes/{box}/sessions/{session}", cli_box_sessions::show)
        .middleware(Timeout::after(75.seconds()));
}

fn cli_archives(route: &mut Router) {
    route.get("/cli/archives/{archive}", cli_archives::show);
    route.get("/cli/archives/{archive}/download", cli_archive_downloads::show);
    route.get("/cli/archives/{archive}/sessions/{session}", cli_archive_sessions::show);
}

fn cli_repository_secrets(route: &mut Router) {
    route.get(
        "/cli/repositories/{owner}/{repo}/secrets",
        cli_repository_secrets::index,
    );
    // JSON escaping can make the body several times the value, whose own limit is
    // `MAX_VALUE_BYTES` on the parsed value.
    route
        .put(
            "/cli/repositories/{owner}/{repo}/secrets/{name}",
            cli_repository_secrets::update,
        )
        .middleware(LimitBody::bytes(512 * 1024));
    route
        .delete(
            "/cli/repositories/{owner}/{repo}/secrets/{name}",
            cli_repository_secrets::destroy,
        )
        .middleware(LimitBody::bytes(SMALL_BODY));
    route
        .post(
            "/cli/repositories/{owner}/{repo}/image/rebuilds",
            cli_dockerfile_rebuilds::store,
        )
        .middleware(LimitBody::bytes(SMALL_BODY));
}

fn cli_cleanup(route: &mut Router) {
    route.get("/cli/cleanup", cli_cleanup::show);
    route
        .put("/cli/cleanup/mode", cli_cleanup_mode::update)
        .middleware(LimitBody::bytes(SMALL_BODY));
    route
        .post("/cli/cleanup/runs", cli_cleanup_runs::store)
        .middleware(LimitBody::bytes(SMALL_BODY));
    route
        .post("/cli/cleanup/boxes/{box}/runs", cli_cleanup_box_runs::store)
        .middleware(LimitBody::bytes(SMALL_BODY));
}

pub fn mcp(route: &mut Router) {
    route
        .post("/mcp", crate::http::handlers::mcp::store)
        .middleware(Timeout::after(5.minutes()));
}
