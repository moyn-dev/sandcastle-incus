use serde_json::json;

use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/repositories/{owner}/{repo}/secrets",
            web: |subject| Call::get(format!("/{}/secrets", subject.repository)),
            api: |subject| Call::get(format!("/api/cli/repositories/{}/secrets", subject.repository)),
            sc: None,
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "PUT /cli/repositories/{owner}/{repo}/secrets/{name}",
            web: |subject| {
                Call::post(format!("/{}/secrets", subject.repository))
                    .with(json!({ "name": "API_KEY", "value": "a-value-for-the-table" }))
            },
            api: |subject| {
                Call::put(format!("/api/cli/repositories/{}/secrets/API_KEY", subject.repository))
                    .with(json!({ "value": "a-value-for-the-table" }))
            },
            sc: None,
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "DELETE /cli/repositories/{owner}/{repo}/secrets/{name}",
            web: |subject| Call::delete(format!("/{}/secrets/API_KEY", subject.repository)),
            api: |subject| Call::delete(format!("/api/cli/repositories/{}/secrets/API_KEY", subject.repository)),
            sc: None,
            fakes: None,
            records: &[],
        },
    ]
}
