use super::{Call, Row};

const SESSION: &str = "5f0c1d2e-aaaa-bbbb-cccc-0123456789ab";

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/boxes/{box}/sessions",
            web: |subject| Call::get(format!("/boxes/{}/sessions", subject.machine)),
            api: |subject| Call::get(format!("/api/cli/boxes/{}/sessions", subject.machine)),
            sc: Some(|project| {
                project.with(
                    "sc connect -q * -- *sort -k3,3nr*",
                    format!("claude 120 1765000000 -home-dev-kitchen/{SESSION}.jsonl\n"),
                )
            }),
            fakes: None,
            records: &[],
        },
        Row {
            endpoint: "GET /cli/boxes/{box}/sessions/{session}",
            web: |subject| Call::get(format!("/boxes/{}/sessions/{SESSION}?from=0", subject.machine)),
            api: |subject| Call::get(format!("/api/cli/boxes/{}/sessions/{SESSION}?from=0", subject.machine)),
            sc: Some(|project| project.with("sc connect -q * -- *stat -c*", "0 0\n")),
            fakes: None,
            records: &[],
        },
    ]
}
