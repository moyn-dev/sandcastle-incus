use super::{Call, Row};

pub fn rows() -> Vec<Row> {
    vec![Row {
        endpoint: "POST /cli/boxes/{box}/pairing",
        web: |subject| Call::post(format!("/boxes/{}/pairing", subject.machine)),
        api: |subject| Call::post(format!("/api/cli/boxes/{}/pairing", subject.machine)),
        sc: Some(|project| {
            project.with(
                "sc connect -q *box.sh pair*",
                "Pairing id: pair-123\nPairing URL: http://0.0.0.0:3773/pair#token=parity\nApp link: t3code://pair?token=parity\n",
            )
        }),
        fakes: None,
        records: &[],
    }]
}
