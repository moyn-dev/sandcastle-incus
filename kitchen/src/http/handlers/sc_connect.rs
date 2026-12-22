use laravel::prelude::*;

/// The handler that opens a Box's `sc-connect://` link in a terminal on a person's computer.
/// `bash sc-connect install` makes it the handler for such links.
const SCRIPT: &str = include_str!("../../../resources/sc-connect/sc-connect");

pub async fn show() -> laravel::Result<Response> {
    Ok(SCRIPT.with_headers([
        ("content-type", "text/x-shellscript; charset=utf-8"),
        ("content-disposition", "attachment; filename=\"sc-connect\""),
    ]))
}
