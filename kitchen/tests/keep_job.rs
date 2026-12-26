//! The Keep job (#613, ADR-0008 decisions 24 to 28).

use app::actions::github::GitRef;
use app::models::{Job, JobKind, JobState, KeptRefs, User};
use laravel::model::{create, update};
use laravel::testing::prelude::*;

fn kitchen() -> Application {
    app::testing::configure().create()
}

#[laravel::test(app = kitchen)]
async fn a_keep_job_keeps_its_repository_and_refs_on_its_row(_app: Application) -> laravel::Result<()> {
    let bob = User::factory().create().await?;
    let job = create!(Job {
        kind: JobKind::Keep,
        machine: "bob-x-abc",
        user_id: bob.id,
        owner: "",
        repo: "",
        state: JobState::Queued,
        kept_repository_id: Some(8100_u64),
        kept_repository: Some("moyn-dev/kept".to_owned()),
    })
    .await?;
    assert_eq!(job.kept_refs, None);

    let refs = KeptRefs(vec![GitRef {
        name: "refs/heads/main".to_owned(),
        object: "1111111111111111111111111111111111111111".to_owned(),
    }]);
    update!(Job::query().filter(Job::id.eq(job.id)) { kept_refs: Some(refs.clone()) }).await?;

    let read = Job::find(job.id).await?.expect("the job");
    assert_eq!(read.kind, JobKind::Keep);
    assert_eq!(read.kept_repository_id, Some(8100));
    assert_eq!(read.kept_repository.as_deref(), Some("moyn-dev/kept"));
    assert_eq!(read.kept_refs, Some(refs));

    Ok(())
}
