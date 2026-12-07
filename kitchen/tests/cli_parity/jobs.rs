use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![Row {
        endpoint: "GET /cli/jobs/{job}",
        web: |subject| Call::get(format!("/jobs/{}", subject.job)),
        api: |subject| Call::get(format!("/api/cli/jobs/{}", subject.job)),
        sc: None,
        fakes: None,
        records: &[],
    }]
}
