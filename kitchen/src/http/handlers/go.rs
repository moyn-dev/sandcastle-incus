use laravel::config::Section;
use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::launch;
use crate::config::github::GitHub;

#[laravel::query]
pub struct Pasted {
    #[default]
    url: String,
}

/// A pasted GitHub URL, short reference or Markdown link, on to the launch page of what it names.
pub async fn show(Query(pasted): Query<Pasted>, github: Section<GitHub>) -> laravel::Result<Response> {
    let org = github.org.as_deref().unwrap_or_default();
    let github_url = &laravel::config().social.github_url;

    match launch::pasted(&pasted.url, github_url, org) {
        Ok(target) if target.repository.owner().eq_ignore_ascii_case(org) => {
            Ok(Redirect::to(target.path()).status(303).into_response())
        }
        Ok(_) => Err(laravel::abort(404)),
        Err(error) => Ok(inertia::render(
            "Go/Show",
            props! {
                url => pasted.url,
                error => error.to_string(),
            },
        )
        .with_status(400)
        .into_response()),
    }
}
