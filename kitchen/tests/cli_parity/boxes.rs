use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/boxes",
            web: |_| Call::get("/boxes"),
            api: |_| Call::get("/api/cli/boxes"),
            sc: None,
            fakes: None,
            records: &[("boxes", "machine"), ("archives", "id")],
        },
        Row {
            endpoint: "GET /cli/boxes",
            web: |_| Call::get("/boxes?view=others"),
            api: |_| Call::get("/api/cli/boxes?view=others"),
            sc: None,
            fakes: None,
            records: &[("boxes", "machine"), ("archives", "id")],
        },
        Row {
            endpoint: "GET /cli/boxes",
            web: |_| Call::get("/boxes?view=deleted"),
            api: |_| Call::get("/api/cli/boxes?view=deleted"),
            sc: None,
            fakes: None,
            records: &[("boxes", "machine"), ("archives", "id")],
        },
        Row {
            endpoint: "GET /cli/boxes/{box}",
            web: |subject| Call::get(format!("/boxes/{}/log", subject.machine)),
            api: |subject| Call::get(format!("/api/cli/boxes/{}", subject.machine)),
            sc: None,
            fakes: None,
            records: &[],
        },
    ]
}
