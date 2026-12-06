use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![Row {
        endpoint: "GET /cli/jobs",
        web: |_| Call::get("/jobs"),
        api: |_| Call::get("/api/cli/jobs"),
        sc: None,
        fakes: None,
        records: &[("running", "id"), ("past", "id")],
    }]
}
