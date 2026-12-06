use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/me",
            web: |_| Call::get("/"),
            api: |_| Call::get("/api/cli/me"),
            sc: None,
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "GET /cli/admin/github-app",
            web: |_| Call::get("/admin/github-app"),
            api: |_| Call::get("/api/cli/admin/github-app"),
            sc: None,
            fakes: None,
            records: &[],
        },
    ]
}
