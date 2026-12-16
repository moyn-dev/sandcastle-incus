use super::{Call, Row};

const SESSION: &str = "5f0c1d2e-aaaa-bbbb-cccc-0123456789ab";

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/boxes/{box}/t3",
            web: |subject| Call::get(format!("/boxes/{}/t3?fresh=1", subject.machine)),
            api: |subject| Call::get(format!("/api/cli/boxes/{}/t3", subject.machine)),
            sc: Some(|project| project.with("sc connect -q *", include_str!("../fixtures/t3-unused.txt"))),
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "DELETE /cli/boxes/{box}/t3/sessions/{id}",
            web: |subject| Call::delete(format!("/boxes/{}/t3/sessions/{SESSION}", subject.machine)),
            api: |subject| Call::delete(format!("/api/cli/boxes/{}/t3/sessions/{SESSION}", subject.machine)),
            sc: Some(|project| project.with("sc connect -q *", "")),
            fakes: None,
            records: &[],
        },
    ]
}
