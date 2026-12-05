use laravel::config::Section;
use laravel::prelude::*;

use crate::config::herdr::Herdr;

/// kitchen-setup's `herdr-add`, the handler that opens a Box's `herdr-add://` link on a person's
/// computer. `bash herdr-add install` makes it the handler for such links.
const SCRIPT: &str = include_str!("../../../resources/herdr/herdr-add");

pub async fn show(herdr: Section<Herdr>) -> laravel::Result<Response> {
    if !herdr.links {
        return Err(laravel::abort(404));
    }

    Ok(SCRIPT.with_headers([
        ("content-type", "text/x-shellscript; charset=utf-8"),
        ("content-disposition", "attachment; filename=\"herdr-add\""),
    ]))
}
