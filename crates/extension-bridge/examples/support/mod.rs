//! In-memory test adapter only. No disk, process, network or automatic success.
use extension_bridge::*;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Mutex,
};
use tokio::sync::broadcast;
#[derive(Default)]
struct Rows {
    jobs: BTreeMap<ContentId, Task>,
    checks: BTreeSet<ContentId>,
}
pub struct Fixture {
    rows: Mutex<Rows>,
    changes: broadcast::Sender<Task>,
    removals: broadcast::Sender<Removal>,
}
impl Default for Fixture {
    fn default() -> Self {
        Self {
            rows: Mutex::default(),
            changes: broadcast::channel(64).0,
            removals: broadcast::channel(64).0,
        }
    }
}
impl Fixture {
    fn publish(&self, t: &Task) -> Task {
        let _ = self.changes.send(t.clone());
        t.clone()
    }
    pub fn transition(&self, at: Attempt, status: Status, percent: u8) -> Result<Task> {
        let mut rows = self.rows.lock().unwrap();
        let t = rows.jobs.get_mut(&at.url_id).ok_or(Failure::NotFound)?;
        if t.attempt != at.attempt
            || matches!(
                t.status,
                Status::Cancelled | Status::Completed | Status::Failed
            )
        {
            return Err(Failure::Conflict);
        }
        t.status = status;
        t.percent = percent;
        t.revision += 1;
        t.error = (status == Status::Failed).then(|| "Synthetic output missing".into());
        Ok(self.publish(t))
    }
}
impl Backend for Fixture {
    fn start(&self, d: Download) -> Result<Task> {
        let mut r = self.rows.lock().unwrap();
        if let Some(t) = r.jobs.get(&d.id) {
            return Ok(t.clone());
        }
        let t = Task {
            url_id: d.id.clone(),
            status: Status::Pending,
            attempt: 1,
            revision: 1,
            percent: 0,
            error: None,
        };
        r.jobs.insert(d.id, t.clone());
        Ok(self.publish(&t))
    }
    fn stop(&self, a: Attempt) -> Result<Task> {
        self.transition(a, Status::Cancelled, 0)
    }
    fn retry(&self, a: Attempt) -> Result<Task> {
        let mut r = self.rows.lock().unwrap();
        let t = r.jobs.get_mut(&a.url_id).ok_or(Failure::NotFound)?;
        if a.attempt != t.attempt || !matches!(t.status, Status::Cancelled | Status::Failed) {
            return Err(Failure::Conflict);
        }
        t.attempt += 1;
        t.revision = 1;
        t.status = Status::Pending;
        t.error = None;
        t.percent = 0;
        Ok(self.publish(t))
    }
    fn current(&self) -> Result<Vec<Task>> {
        let r = self.rows.lock().unwrap();
        let mut counts = [0; 6];
        Ok(r.jobs
            .values()
            .rev()
            .take(OVERVIEW_LIMIT)
            .filter(|t| {
                let count = &mut counts[t.status as usize];
                *count += 1;
                *count <= PER_STATUS
            })
            .cloned()
            .collect())
    }
    fn lookup(&self, id: &ContentId) -> Result<TaskState> {
        let r = self.rows.lock().unwrap();
        let task = r.jobs.get(id).cloned();
        Ok(TaskState {
            through_attempt: task.as_ref().map_or(0, |t| t.attempt),
            task,
        })
    }
    fn mark(&self, id: ContentId, marked: bool) -> Result<()> {
        let mut r = self.rows.lock().unwrap();
        if marked {
            r.checks.insert(id);
        } else {
            r.checks.remove(&id);
        }
        Ok(())
    }
    fn add_checks(&self, ids: &[ContentId]) -> Result<()> {
        self.rows.lock().unwrap().checks.extend(ids.iter().cloned());
        Ok(())
    }
    fn history_page(&self, after: Option<&ContentId>, limit: usize) -> Result<Vec<ContentId>> {
        let r = self.rows.lock().unwrap();
        let all: BTreeSet<_> = r
            .checks
            .iter()
            .chain(
                r.jobs
                    .values()
                    .filter(|t| t.status == Status::Completed)
                    .map(|t| &t.url_id),
            )
            .collect();
        Ok(all
            .into_iter()
            .filter(|id| after.is_none_or(|a| *id > a))
            .take(limit)
            .cloned()
            .collect())
    }
    fn subscribe(&self) -> broadcast::Receiver<Task> {
        self.changes.subscribe()
    }
    fn subscribe_removed(&self) -> broadcast::Receiver<Removal> {
        self.removals.subscribe()
    }
}
