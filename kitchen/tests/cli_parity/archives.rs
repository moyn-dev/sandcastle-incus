use std::any::Any;

use laravel::storage;

use super::{Call, Row};

const SESSION: &str = "0b9c-session";

pub fn rows() -> Vec<Row> {
    vec![
        Row {
            endpoint: "GET /cli/archives/{archive}",
            web: |subject| Call::get(format!("/archives/{}", subject.archive)),
            api: |subject| Call::get(format!("/api/cli/archives/{}", subject.archive)),
            sc: None,
            fakes: Some(empty_disk),
        },
        Row {
            endpoint: "GET /cli/archives/{archive}/sessions/{session}",
            web: |subject| Call::get(format!("/archives/{}/sessions/{SESSION}", subject.archive)),
            api: |subject| Call::get(format!("/api/cli/archives/{}/sessions/{SESSION}", subject.archive)),
            sc: None,
            fakes: Some(empty_disk),
        },
        Row {
            endpoint: "GET /cli/archives/{archive}/download",
            web: |subject| Call::get(format!("/archives/{}/download", subject.archive)),
            api: |subject| Call::get(format!("/api/cli/archives/{}/download", subject.archive)),
            sc: None,
            fakes: Some(empty_disk),
        },
    ]
}

/// An empty fake disk, so no row reads or writes the Kitchen's own storage. The subjects'
/// archives have no file (`deleted_archive`), so a person the finder lets in gets the answer for a
/// missing file from the page and the API alike. The finder's refusals, `404` and `428`, come
/// before the file is read and are what these rows compare. A disk can only be faked before the
/// app first uses one, so after a row that used it this holds nothing.
fn empty_disk() -> Box<dyn Any> {
    Box::new(storage::fake("local").ok())
}
