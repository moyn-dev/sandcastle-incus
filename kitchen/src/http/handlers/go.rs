use laravel::inertia::{self, props};
use laravel::prelude::*;

use crate::actions::{launch, owners};

#[laravel::query]
pub struct Pasted {
    #[default]
    url: String,
}

/// A pasted GitHub URL, short reference or Markdown link, on to the launch page of what it names.
pub async fn show(Query(pasted): Query<Pasted>) -> laravel::Result<Response> {
    let github_url = &laravel::config().social.github_url;

    match launch::pasted(&pasted.url, github_url, &owners::default_owner()) {
        Ok(target) if owners::admits(target.repository.owner()) => {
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
