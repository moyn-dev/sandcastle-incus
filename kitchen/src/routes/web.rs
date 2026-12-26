use laravel::http::middleware::{LimitBody, PreventRequestForgery, Throttle, Timeout};
use laravel::prelude::*;

use crate::http::handlers::{
    archive_downloads, archive_sessions, archives, box_changes, box_launch_history, box_list, box_logs, box_pairings,
    box_sessions, box_stats, box_statuses, box_stops, box_t3, box_t3_opens, boxes, cleanup, cleanup_box_runs,
    cleanup_mode, cleanup_runs, dashboard_streams, fallback, github_app, github_app_setup, github_sign_in, go,
    herdr_add, home, image_rebuilds, job_list, job_states, jobs, jot, launch, launches, links, pull_launch,
    repository_launch, repository_secrets, sc_connect, settings, sign_out, simulated_sign_in, stats,
    stats_session_evaluations, stats_session_exports, stats_session_ratings, stats_sessions, tools, warning_counts,
    warning_dismissals, warnings, x_key,
};
use crate::http::handlers::{
    box_keeps, box_links, cli_approval, workstation_approval, workstation_launching, workstation_mcp_tokens,
    workstation_rules, workstations,
};
use crate::http::handlers::{terminal, terminal_socket};

pub fn routes(route: &mut Router) {
    route.get("/", home::show);
    // The Dashboard's stream (#567) stays open while its tab is: the request timeout is not for it.
    route
        .get("/dashboard/stream", dashboard_streams::show)
        .middleware(Timeout::none());

    route.get("/auth/github/redirect", github_sign_in::redirect);
    route.get("/auth/github/callback", github_sign_in::callback);
    route.post("/sign-out", sign_out::store);

    route.get("/cli", cli_approval::show);
    route
        .post("/cli", cli_approval::store)
        .middleware(Throttle::per_minute(10).bucket("cli-approvals"));

    route.get("/settings/workstations/approve", workstation_approval::show);
    route.post("/settings/workstations/approve", workstation_approval::store);
    // A person's Workstations and rules (ADR-0009), on the Settings page.
    route.put("/settings/workstations/{workstation}", workstations::update);
    route.delete("/settings/workstations/{workstation}", workstations::destroy);
    route.post(
        "/settings/workstations/{workstation}/mcp-token",
        workstation_mcp_tokens::store,
    );
    route.delete(
        "/settings/workstations/{workstation}/mcp-token",
        workstation_mcp_tokens::destroy,
    );
    route.put(
        "/settings/workstations/{workstation}/launching",
        workstation_launching::update,
    );
    route.post("/settings/workstation-rules", workstation_rules::store);
    route.put("/settings/workstation-rules/{rule}", workstation_rules::update);
    route.delete("/settings/workstation-rules/{rule}", workstation_rules::destroy);

    route.get("/jobs/{job}", jobs::show);

    route.get("/boxes/{machine}/terminal", terminal::show);
    // A terminal stays open for hours: the request timeout is not for it.
    route
        .get("/boxes/{machine}/terminal/socket", terminal_socket::show)
        .middleware(Timeout::none());

    route.delete("/boxes/{machine}", boxes::destroy);
    route.post("/boxes/{machine}/stop", box_stops::store);
    route.put("/boxes/{machine}/link", box_links::update);
    route.post("/boxes/{machine}/keeps", box_keeps::store);
    route.get("/archives/{archive}", archives::show);
    route.get("/archives/{archive}/download", archive_downloads::show);
    route.get("/archives/{archive}/sessions/{session}", archive_sessions::show);

    route.get("/boxes", box_list::index);
    route.get("/boxes/{machine}/log", box_logs::show);
    route.get("/boxes/{machine}/status", box_statuses::show);
    route.get("/boxes/{machine}/changes", box_changes::show);
    route.get("/boxes/{machine}/history", box_launch_history::index);
    route.get("/boxes/{machine}/stats", box_stats::show);
    route.get("/stats", stats::index);
    route.get("/tools", tools::index);
    // The sessions explorer (#436). The fixed first segment keeps them from `/{owner}/{repo}`, and
    // the fixed `export.*` segments win over `{id}`. An export or a transcript part reads a large
    // archive.
    route
        .get("/stats/sessions/export.jsonl", stats_session_exports::jsonl)
        .middleware(Timeout::after(2.minutes()));
    route
        .get("/stats/sessions/export.csv", stats_session_exports::csv)
        .middleware(Timeout::after(2.minutes()));
    route
        .get("/stats/sessions/{id}", stats_sessions::show)
        .middleware(Timeout::after(2.minutes()));
    route.put("/stats/sessions/{id}/rating", stats_session_ratings::update);
    route
        .post("/stats/sessions/{id}/evaluation", stats_session_evaluations::store)
        .middleware(Throttle::per_minute(10));
    route.get("/boxes/{machine}/t3", box_t3::show);
    route
        .post("/boxes/{machine}/t3/pairing", box_t3::create)
        .middleware(Timeout::after(3.minutes()))
        .middleware(Throttle::per_minute(10));
    route
        .get("/boxes/{machine}/t3/open", box_t3_opens::show)
        .middleware(Timeout::after(3.minutes()))
        .middleware(Throttle::per_minute(10));
    route.delete("/boxes/{machine}/t3/pairing", box_t3::revoke);
    route.delete("/boxes/{machine}/t3/sessions/{id}", box_t3::disconnect);
    route.get("/boxes/{machine}/pairing", box_pairings::show);
    route
        .post("/boxes/{machine}/pairing", box_pairings::store)
        .middleware(Timeout::after(3.minutes()))
        .middleware(Throttle::per_minute(10));

    route.get("/jot", jot::show);
    route.put("/jot", jot::update);
    route.delete("/jot", jot::destroy);

    route.get("/jobs", job_list::index);

    // Warnings (#551). One fixed segment first, so `/{owner}/{repo}` does not take them.
    route.get("/warnings", warnings::index);
    route.get("/warnings/count", warning_counts::show);
    route.post("/warnings/dismissals", warning_dismissals::store);
    route.delete("/warnings/dismissals", warning_dismissals::destroy);
    route.get("/settings", settings::show);

    route.get("/jobs/{job}/state", job_states::show);
    route.get("/herdr-add", herdr_add::show);
    route.get("/sc-connect", sc_connect::show);

    // GitHub, `sc ls` and `sc connect` each have their own limit, which together exceed 30 seconds.
    route
        .get("/boxes/{machine}/sessions", box_sessions::index)
        .middleware(Timeout::after(75.seconds()));
    route
        .get("/boxes/{machine}/sessions/{session}", box_sessions::show)
        .middleware(Timeout::after(75.seconds()));

    // The Kitchen's own GitHub App. Fixed first segments, so `/{owner}/{repo}` does not take them.
    route
        .get("/setup/github-app", github_app_setup::show)
        .middleware(Throttle::per_minute(30));
    route.get("/setup/github-app/callback", github_app_setup::callback);
    route.get("/admin/github-app", github_app::show);
    // X's app-only key (#613, ADR-0010): a Kitchen admin's alone, in the browser only.
    route.get("/admin/x-key", x_key::show);
    route
        .put("/admin/x-key", x_key::update)
        .middleware(Throttle::per_minute(10).bucket("x-key"))
        .middleware(LimitBody::bytes(4096));
    route
        .delete("/admin/x-key", x_key::destroy)
        .middleware(Throttle::per_minute(10).bucket("x-key"))
        .middleware(LimitBody::bytes(4096));

    route.get("/cleanup", cleanup::show);
    route.put("/cleanup/mode", cleanup_mode::update);
    route.post("/cleanup/runs", cleanup_runs::store);
    route.post("/cleanup/boxes/{machine}/runs", cleanup_box_runs::store);

    route.get("/go", go::show);
    // The Link preview (#613). Fixed first segment, before `/{owner}/{repo}`.
    route.get("/links", links::index);
    route
        .post("/links", links::store)
        .middleware(Throttle::per_minute(20).bucket("link-previews"));
    route.get("/links/{draft}", links::show);
    route.put("/links/{draft}", links::update);
    route.delete("/links/{draft}", links::destroy);
    route.post("/links/{draft}/launches", links::launch);
    route.post("/launches", launches::store);

    route.get("/{owner}/{repo}/issues/{number}", launch::show);
    route.post("/{owner}/{repo}/issues/{number}", launch::store);

    route.get("/{owner}/{repo}/pull/{number}", pull_launch::show);
    route.post("/{owner}/{repo}/pull/{number}", pull_launch::store);
    route.get("/{owner}/{repo}", repository_launch::show);
    route.post("/{owner}/{repo}", repository_launch::store);

    route.post("/{owner}/{repo}/image/rebuilds", image_rebuilds::store);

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
