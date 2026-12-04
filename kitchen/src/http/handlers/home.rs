use laravel::config::Section;
use laravel::inertia::{self, Page, props};

use crate::config::github::GitHub;

/// The home page, and where a guest is sent to sign in.
#[laravel::auth::page(login)]
pub async fn show(github: Section<GitHub>) -> Page {
    inertia::render(
        "Home",
        props! {
            version => crate::build::VERSION,
            org => github.org.clone(),
            simulated => github.simulate_token.is_some(),
        },
    )
}
