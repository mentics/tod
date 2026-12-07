//! Timings on the worker handling an explicit Resume. All steps update one
//! timeline row, so automatic retries and command output don't fill Activity.

use std::cell::RefCell;
use std::sync::Arc;
use std::time::Instant;

use uuid::Uuid;

use crate::fleet::{FleetMutation, FleetStore};
use crate::node_timeline::{KIND_RESUME, ResumeDetail, ResumeStep, TimelineEntry};
use crate::outline::{repos::node::NodeRepo, uuid_blob::now_ms};

thread_local! {
    static CURRENT: RefCell<Option<Recording>> = const { RefCell::new(None) };
}

struct Recording {
    fleet: Arc<FleetStore>,
    entry: TimelineEntry,
    detail: ResumeDetail,
}

impl Recording {
    fn save(&mut self) {
        let result = (|| -> anyhow::Result<()> {
            self.entry.detail = serde_json::to_string(&self.detail)?;
            self.fleet.enqueue(FleetMutation::RecordTimeline(Box::new(self.entry.clone())))?;
            Ok(())
        })();
        if let Err(err) = result {
            tracing::error!(node = %self.entry.node_id, "could not record Resume activity: {err:#}");
        }
    }
}

/// Installs the recorder for this worker. Dropping it removes the scope even
/// if the worker unwinds.
#[must_use = "keep the Resume recording on the worker's stack"]
pub struct Scope(Option<Recording>);

impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.with(|current| current.replace(self.0.take()));
    }
}

pub fn start(fleet: Arc<FleetStore>, node: Uuid, clicked_at: i64) -> Scope {
    let phase = match fleet.read(|conn| NodeRepo::new(conn).get_lifecycle(node)) {
        Ok(phase) => phase.unwrap_or_default(),
        Err(err) => {
            tracing::error!(%node, "could not read the phase for Resume activity: {err:#}");
            String::new()
        }
    };
    let mut entry = TimelineEntry::new(node, KIND_RESUME, &phase, "Resume", false, String::new());
    entry.at = clicked_at;
    entry.by_user = true;
    let mut recording = Recording {
        fleet,
        entry,
        detail: ResumeDetail {
            steps: vec![ResumeStep {
                label: "Hand off Resume to the worker".into(),
                started_at: clicked_at,
                elapsed_ms: Some(now_ms().saturating_sub(clicked_at).max(0)),
                failed: false,
            }],
            outcome: None,
        },
    };
    recording.save();
    Scope(CURRENT.with(|current| current.replace(Some(recording))))
}

pub fn complete(outcome: &str, failed: bool) {
    CURRENT.with(|current| {
        if let Some(recording) = current.borrow_mut().as_mut() {
            recording.detail.outcome = Some(outcome.to_string());
            recording.entry.failed = failed;
            recording.save();
        }
    });
}

pub struct Step {
    row: Option<(Uuid, usize)>,
    started: Instant,
}

pub fn begin(label: impl Into<String>) -> Step {
    let started = Instant::now();
    let row = CURRENT.with(|current| {
        let mut current = current.borrow_mut();
        let recording = current.as_mut()?;
        let index = recording.detail.steps.len();
        recording.detail.steps.push(ResumeStep {
            label: label.into(),
            started_at: now_ms(),
            elapsed_ms: None,
            failed: false,
        });
        recording.save();
        Some((recording.entry.id, index))
    });
    Step { row, started }
}

impl Step {
    pub fn finish(self, failed: bool) {
        let Some((id, index)) = self.row else { return };
        CURRENT.with(|current| {
            let mut current = current.borrow_mut();
            if let Some(recording) = current.as_mut().filter(|recording| recording.entry.id == id) {
                let step = &mut recording.detail.steps[index];
                step.elapsed_ms = Some(self.started.elapsed().as_millis() as i64);
                step.failed = failed;
                recording.save();
            }
        });
    }
}

pub fn measure<T, E>(label: impl Into<String>, run: impl FnOnce() -> Result<T, E>) -> Result<T, E> {
    let step = begin(label);
    let result = run();
    step.finish(result.is_err());
    result
}
