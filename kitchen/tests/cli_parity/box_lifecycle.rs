use super::{Call, Row};

/// Holds every stop and delete job, so no row runs one.
fn held_jobs() -> Box<dyn std::any::Any> {
    Box::new(laravel::queue::fake())
}

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "POST /cli/boxes/{box}/stop",
            web: |subject| Call::post(format!("/boxes/{}/stop", subject.machine)),
            api: |subject| Call::post(format!("/api/cli/boxes/{}/stop", subject.machine)),
            sc: None,
            fakes: Some(held_jobs),
            records: &[],
        },
        Row {
            endpoint: "DELETE /cli/boxes/{box}",
            web: |subject| Call::delete(format!("/boxes/{}", subject.machine)),
            api: |subject| Call::delete(format!("/api/cli/boxes/{}", subject.machine)),
            sc: None,
            fakes: Some(held_jobs),
            records: &[],
        },
    ]
}
