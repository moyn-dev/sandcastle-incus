use serde_json::json;

use super::{Call, Row};

/// A run that starts is queued and never run: the rows ask who may start one, not what it does.
fn no_run_runs() -> Box<dyn std::any::Any> {
    Box::new(laravel::queue::fake())
}

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/cleanup",
            web: |_| Call::get("/cleanup"),
            api: |_| Call::get("/api/cli/cleanup"),
            sc: None,
            fakes: None,
            records: &[("boxes", "machine")],
        },
        Row {
            endpoint: "PUT /cli/cleanup/mode",
            web: |_| Call::put("/cleanup/mode").with(json!({ "mode": "report" })),
            api: |_| Call::put("/api/cli/cleanup/mode").with(json!({ "mode": "report" })),
            sc: None,
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "POST /cli/cleanup/runs",
            web: |_| Call::post("/cleanup/runs"),
            api: |_| Call::post("/api/cli/cleanup/runs"),
            sc: None,
            fakes: Some(no_run_runs),
            records: &[],
        },
        Row {
            endpoint: "POST /cli/cleanup/boxes/{box}/runs",
            web: |subject| Call::post(format!("/cleanup/boxes/{}/runs", subject.machine)),
            api: |subject| Call::post(format!("/api/cli/cleanup/boxes/{}/runs", subject.machine)),
            sc: None,
            fakes: Some(no_run_runs),
            records: &[],
        },
    ]
}
