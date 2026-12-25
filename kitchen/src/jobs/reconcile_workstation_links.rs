use laravel::queue::{Queueable, job};
use serde::{Deserialize, Serialize};

use crate::actions::workstation_links;
use crate::models::{BoxRecord, User};

/// Whose Workstation links a reconcile looks at.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reconcile {
    /// Every Box of a person, after a rule or a Workstation's access changed.
    Person(u64),
    /// One Box, after its Link to changed.
    Box(u64),
    /// The Boxes with a link row of a Workstation just removed.
    Removed(u64),
}

/// Ends the Workstation links that a change made stale (ADR-0009, decision 15), off the web
/// request that made the change. The reconcile is stateless, so a retry, or two changes before it
/// runs, end as one. What it cannot reach now waits for the sweep. It runs on the queue `sessions`
/// (`kitchen-bake.service`), so a slow Box never holds up a Launch on the default worker.
#[derive(Queueable)]
pub struct ReconcileWorkstationLinks {
    pub of: Reconcile,
}

#[job(queue = "sessions", tries = 3, backoff = [30.seconds(), 2.minutes()], timeout = 10.minutes())]
impl ReconcileWorkstationLinks {
    async fn handle(self) -> laravel::Result<()> {
        match self.of {
            Reconcile::Person(user_id) => match User::find(user_id).await? {
                Some(user) => workstation_links::reconcile_person(&user).await,
                None => Ok(()),
            },
            Reconcile::Box(box_id) => match BoxRecord::find(box_id).await? {
                Some(record) => workstation_links::reconcile(&record).await,
                None => Ok(()),
            },
            Reconcile::Removed(workstation_id) => workstation_links::reconcile_removed(workstation_id).await,
        }
    }
}
