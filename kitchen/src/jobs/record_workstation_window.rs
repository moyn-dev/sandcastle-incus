use laravel::queue::{Queueable, job};

use crate::actions::workstation_links;
use crate::models::BoxRecord;

/// Reads what a Workstation's pairing code became once its window closed (ADR-0009, decision
/// 12), then reconciles the Box. A Box that is stopped waits for the sweep after it runs again.
#[derive(Queueable)]
pub struct RecordWorkstationWindow {
    pub box_id: u64,
}

#[job(queue = "sessions", timeout = 6.minutes())]
impl RecordWorkstationWindow {
    async fn handle(self) -> laravel::Result<()> {
        let Some(record) = BoxRecord::find(self.box_id).await? else {
            return Ok(());
        };

        workstation_links::reconcile(&record).await
    }
}
