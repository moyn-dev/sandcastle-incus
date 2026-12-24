use super::{Call, Row};

/// The Tools page (#576) and `sc kitchen tools`: the person's own Boxes, and with `others` the
/// Dashboard's Others view beside them.
pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/tools",
            web: |_| Call::get("/tools"),
            api: |_| Call::get("/api/cli/tools"),
            sc: None,
            fakes: None,
            records: &[("boxes", "machine")],
        },
        Row {
            endpoint: "GET /cli/tools",
            web: |_| Call::get("/tools?boxes=others"),
            api: |_| Call::get("/api/cli/tools?boxes=others"),
            sc: None,
            fakes: None,
            records: &[("boxes", "machine")],
        },
    ]
}
