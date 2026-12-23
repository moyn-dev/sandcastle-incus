//! `KITCHEN_SIMULATE_GITHUB_DELAY_MS` (#567): simulated GitHub answers late by that much. Only
//! the simulated branch of `Source::of` reads it, so real GitHub never waits for it.

mod support;

use std::time::{Duration, Instant};

use app::actions::github::{self, RepositoryAccess, SimulatedPerson};
use laravel::testing::prelude::*;
use support::cli::kitchen;

const DELAY: Duration = Duration::from_millis(400);

fn slow_simulated_app() -> Application {
    kitchen().with_env("KITCHEN_SIMULATE_GITHUB_DELAY_MS", "400").create()
}

#[laravel::test(app = slow_simulated_app)]
async fn a_simulated_answer_waits_the_delay(_app: Application) -> laravel::Result<()> {
    let repository = "moyn-dev/demo".parse()?;
    let person = SimulatedPerson {
        login: "ada".to_owned(),
        member: true,
        repositories: [(repository, RepositoryAccess::Write)].into(),
        ..SimulatedPerson::default()
    };

    let started = Instant::now();
    let access = github::repository_access(&person.token()?, &"moyn-dev/demo".parse()?).await?;

    assert_eq!(access, RepositoryAccess::Write);
    assert!(started.elapsed() >= DELAY, "answered after {:?}", started.elapsed());

    Ok(())
}
