use super::{Call, Row, SESSION};

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/archives/{archive}",
            web: |subject| Call::get(format!("/archives/{}", subject.archive)),
            api: |subject| Call::get(format!("/api/cli/archives/{}", subject.archive)),
            sc: None,
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "GET /cli/archives/{archive}/sessions/{session}",
            web: |subject| Call::get(format!("/archives/{}/sessions/{SESSION}", subject.archive)),
            api: |subject| Call::get(format!("/api/cli/archives/{}/sessions/{SESSION}", subject.archive)),
            sc: None,
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "GET /cli/archives/{archive}/download",
            web: |subject| Call::get(format!("/archives/{}/download", subject.archive)),
            api: |subject| Call::get(format!("/api/cli/archives/{}/download", subject.archive)),
            sc: None,
            fakes: None,
            records: &[],
        },
    ]
}
