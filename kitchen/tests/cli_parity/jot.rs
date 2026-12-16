use serde_json::json;

use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/jot",
            web: |_| Call::get("/jot"),
            api: |_| Call::get("/api/cli/jot"),
            sc: None,
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "PUT /cli/jot",
            web: |_| Call::put("/jot").with(json!({ "value": "a-test-automation-token" })),
            api: |_| Call::put("/api/cli/jot").with(json!({ "value": "a-test-automation-token" })),
            sc: None,
            fakes: Some(|| {
                Box::new(crate::support::jot::identities(
                    super::Who::ALL.into_iter().flat_map(|who| [who.person().login; 2]),
                ))
            }),
            records: &[],
        },
        Row {
            endpoint: "DELETE /cli/jot",
            web: |_| Call::delete("/jot"),
            api: |_| Call::delete("/api/cli/jot"),
            sc: None,
            fakes: None,
            records: &[],
        },
    ]
}
