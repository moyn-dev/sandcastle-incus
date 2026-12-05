use laravel::config::queue::{FailedJobs, Queue};
use laravel::config::{self, Env};

// A queued launch carries the launcher's GitHub token, encrypted. The `failed_jobs` table would
// keep that payload for good, and the Kitchen stores no GitHub token. A job's own record
// (`box_jobs`) says how it ended.
#[config::section]
fn queue(env: &Env) -> Queue {
    let mut queue = Queue::from_env(env);
    queue.failed = FailedJobs::Discard;

    queue
}
