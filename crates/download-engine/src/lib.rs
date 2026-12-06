#![doc = include_str!("../README.md")]
mod model;
mod store;
pub use model::*;
pub use store::*;
mod download;
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
mod process;
#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod process {
    use super::*;
    pub(crate) struct Run {
        pub stage: download::Stage,
        pub protocol: download::Protocol,
    }
    pub(crate) fn absent(_: i32) -> bool {
        false
    }
    impl Run {
        pub fn start(_: &Path, _: &Settings, _: &Source) -> Result<Self, Failure> {
            Err(Failure::Spawn(None))
        }
        pub fn receipt(&self) -> Option<i32> {
            unreachable!()
        }
        pub fn stop(&mut self) -> Result<(), Error> {
            Err(Error::Unsupported)
        }
        pub fn poll(&mut self) -> Result<Option<Result<(), Failure>>, Error> {
            Err(Error::Unsupported)
        }
    }
}
use process::Run;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const QUEUE_LIMIT: usize = 256;
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Running,
    Stopped,
    Faulted,
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub struct Engine<S: Store> {
    // Runs must be terminated before dropping the store's exclusive lease.
    runs: BTreeMap<u64, (Attempt, Run)>,
    store: S,
    jobs: BTreeMap<u64, Job>,
    by_source: HashMap<String, u64>,
    waiting: BTreeSet<u64>,
    settings: Settings,
    tool: PathBuf,
    notify: Box<dyn FnMut(Event) + Send>,
    mode: Mode,
}
impl<S: Store> Engine<S> {
    /// `tool` is a trusted installation path from the host, never request data.
    /// `defaults` are used only for a new store. Recovery does not spawn until tick().
    pub fn open(
        mut store: S,
        tool: impl AsRef<Path>,
        defaults: Settings,
        notify: impl FnMut(Event) + Send + 'static,
    ) -> Result<Self, Error> {
        if !cfg!(any(windows, target_os = "linux", target_os = "macos")) {
            return Err(Error::Unsupported);
        }
        let tool = tool.as_ref();
        if !tool.is_absolute() {
            return Err(Error::Settings(
                "executable must be an absolute trusted path",
            ));
        }
        #[cfg(windows)]
        if !tool
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
        {
            return Err(Error::Settings(
                "expected a trusted native .exe (not a script)",
            ));
        }
        let settings = match store.load_settings()? {
            Some(s) => s,
            None => {
                defaults.validate()?;
                store.save_settings(&defaults)?;
                defaults
            }
        };
        settings.validate()?;
        let mut jobs = BTreeMap::new();
        let mut by_source = HashMap::new();
        let mut recover = vec![];
        let mut waiting = BTreeSet::new();
        for j in store.load()? {
            j.source.validate().map_err(|_| Error::InvalidStore)?;
            let row = j.attempt.row;
            if row == 0
                || j.attempt.generation == 0
                || by_source.insert(j.source.id().to_owned(), row).is_some()
                || jobs.contains_key(&row)
            {
                return Err(Error::InvalidStore);
            }
            let repaired = match j.status {
                Status::Launching => return Err(Error::UnresolvedOwner),
                Status::Downloading | Status::Cancelling => {
                    if !j.process_group.is_some_and(process::absent) {
                        return Err(Error::UnresolvedOwner);
                    }
                    if j.status == Status::Cancelling {
                        let mut x = j.clone();
                        x.status = Status::Cancelled;
                        x.process_group = None;
                        x.ended_ms = Some(now_ms());
                        Some(x)
                    } else {
                        Some(j.next_attempt()?)
                    }
                }
                Status::Finalizing => {
                    let mut x = j.clone();
                    x.status = Status::Failed;
                    x.failure = Some(Failure::InterruptedPublish);
                    x.ended_ms = Some(now_ms());
                    Some(x)
                }
                Status::Pending => {
                    let mut x = j.clone();
                    x.status = Status::Queued;
                    Some(x)
                }
                _ => None,
            };
            let j = if let Some(r) = repaired {
                recover.push(r.clone());
                r
            } else {
                j
            };
            if j.status == Status::Queued {
                waiting.insert(row);
            }
            jobs.insert(row, j);
        }
        // A recovery can itself turn an active row into a paged terminal.
        if store.pages_terminals() {
            jobs.retain(|_, j| {
                let keep = !matches!(
                    j.status,
                    Status::Completed | Status::Failed | Status::Cancelled
                );
                if !keep {
                    by_source.remove(j.source.id());
                }
                keep
            });
        }
        // Validate *all* receipts before changing any of them.
        for j in &recover {
            store.save(j)?;
        }
        Ok(Self {
            runs: BTreeMap::new(),
            store,
            jobs,
            by_source,
            waiting,
            settings,
            tool: tool.into(),
            notify: Box::new(notify),
            mode: Mode::Running,
        })
    }
    pub fn settings(&self) -> &Settings {
        &self.settings
    }
    pub fn job(&self, row: u64) -> Option<&Job> {
        self.jobs.get(&row)
    }
    pub fn jobs(&self) -> impl Iterator<Item = &Job> {
        self.jobs.values()
    }
    pub fn active_count(&self) -> usize {
        self.runs.len()
    }
    fn ready(&self) -> Result<(), Error> {
        if self.mode != Mode::Running {
            Err(Error::Closed)
        } else {
            Ok(())
        }
    }
    fn current(&self, a: Attempt) -> Result<&Job, Error> {
        self.job(a.row)
            .filter(|j| j.attempt == a)
            .ok_or(Error::Stale)
    }
    /// The only teardown authority is the live Run, never a receipt from disk.
    /// Visit every run even if one stop fails; retain uncertain handles for retry.
    fn stop_owned(&mut self) -> Result<(), Error> {
        self.runs.retain(|_, (_, run)| run.stop().is_err());
        if self.runs.is_empty() {
            Ok(())
        } else {
            Err(Error::UnresolvedOwner)
        }
    }
    fn fault(&mut self, cause: Error) -> Error {
        if self.mode != Mode::Faulted {
            self.mode = Mode::Faulted;
            // No more writes, events or dispatch. Preserve the initiating error;
            // tick/shutdown retry teardown if any handle could not be stopped.
            let _ = self.stop_owned();
        }
        cause
    }
    fn persist(&mut self, j: &Job) -> Result<(), Error> {
        self.store.save(j).map_err(|e| self.fault(e))
    }
    fn save(&mut self, j: Job) -> Result<(), Error> {
        self.persist(&j)?;
        let row = j.attempt.row;
        if j.status == Status::Queued {
            self.waiting.insert(row);
        } else {
            self.waiting.remove(&row);
        }
        if self.store.pages_terminals()
            && matches!(
                j.status,
                Status::Completed | Status::Failed | Status::Cancelled
            )
        {
            self.jobs.remove(&row);
            self.by_source.remove(j.source.id());
        } else {
            self.jobs.insert(row, j.clone());
        }
        (self.notify)(Event::Changed(j));
        Ok(())
    }
    /// No process or command options in the request surface. Duplicate receipts emit no event.
    pub fn submit(&mut self, url: &str, claimed_id: Option<&str>) -> Result<Receipt, Error> {
        self.ready()?;
        let src = Source::parse(url)?;
        if claimed_id.is_some_and(|id| id != src.id()) {
            return Err(Error::IdMismatch);
        }
        if let Some(row) = self.by_source.get(src.id()) {
            let job = &self.jobs[row];
            if job.source != src {
                return Err(Error::IdMismatch);
            }
            return Ok(Receipt {
                job: job.clone(),
                existing: true,
            });
        }
        if let Some(job) = self.store.terminal_by_id(src.id())? {
            if job.source != src {
                return Err(Error::IdMismatch);
            }
            return Ok(Receipt {
                job,
                existing: true,
            });
        }
        if self.waiting.len() >= QUEUE_LIMIT {
            return Err(Error::Full);
        }
        let suggested = self
            .jobs
            .last_key_value()
            .map_or(Some(1), |(k, _)| k.checked_add(1))
            .ok_or(Error::InvalidStore)?;
        let row = self.store.allocate_row(&src, suggested)?;
        if row == 0 || self.jobs.contains_key(&row) {
            return Err(Error::InvalidStore);
        }
        let job = Job::queued(row, src.clone());
        self.save(job.clone())?;
        self.by_source.insert(src.id().to_owned(), row);
        Ok(Receipt {
            job,
            existing: false,
        })
    }
    pub fn retry(&mut self, a: Attempt) -> Result<Attempt, Error> {
        self.ready()?;
        let j = match self.jobs.get(&a.row) {
            Some(j) => j.clone(),
            None => self.store.terminal_by_row(a.row)?.ok_or(Error::Stale)?,
        };
        if j.attempt != a {
            return Err(Error::Stale);
        }
        if !matches!(j.status, Status::Failed | Status::Cancelled) {
            return Err(Error::State);
        }
        if self.waiting.len() >= QUEUE_LIMIT {
            return Err(Error::Full);
        }
        let next = j.next_attempt()?;
        let token = next.attempt;
        let id = next.source.id().to_owned();
        self.save(next)?;
        self.by_source.insert(id, token.row);
        Ok(token)
    }
    pub fn apply_settings(&mut self, s: Settings) -> Result<(), Error> {
        self.ready()?;
        s.validate()?;
        if s != self.settings {
            self.store.save_settings(&s).map_err(|e| self.fault(e))?;
            self.settings = s;
        }
        Ok(())
    }
    /// Embedders may need to persist transport preferences in the same commit.
    /// The closure is invoked only after validation, before changing effective values.
    pub fn configure(
        &mut self,
        s: Settings,
        persist: impl FnOnce(&mut S, &Settings) -> Result<(), Error>,
    ) -> Result<(), Error> {
        self.ready()?;
        s.validate()?;
        persist(&mut self.store, &s)?;
        self.settings = s;
        Ok(())
    }
    pub fn cancel(&mut self, a: Attempt) -> Result<(), Error> {
        self.ready()?;
        let mut j = self.current(a)?.clone();
        match j.status {
            Status::Downloading => {
                j.status = Status::Cancelling;
                self.save(j.clone())?;
                self.stop_run(a)?;
            }
            Status::Queued | Status::Pending => (),
            Status::Cancelled => return Ok(()),
            _ => return Err(Error::State),
        }
        j.status = Status::Cancelled;
        j.ended_ms = Some(now_ms());
        j.process_group = None;
        self.save(j)
    }
    fn stop_run(&mut self, a: Attempt) -> Result<(), Error> {
        let (_, run) = self
            .runs
            .get_mut(&a.row)
            .filter(|(token, _)| *token == a)
            .ok_or(Error::Stale)?;
        if let Err(e) = run.stop() {
            return Err(self.fault(e));
        }
        self.runs.remove(&a.row);
        Ok(())
    }
    /// Nonblocking pipe polling; synchronous disk commits and child teardown. Returns
    /// after a bounded number of dispatches even when the executable is missing.
    pub fn tick(&mut self) -> Result<(), Error> {
        if self.mode == Mode::Faulted {
            self.stop_owned()?;
            return Err(Error::Closed);
        }
        self.ready()?;
        self.poll_and_dispatch().map_err(|e| self.fault(e))
    }
    fn poll_and_dispatch(&mut self) -> Result<(), Error> {
        let active: Vec<_> = self.runs.keys().copied().collect();
        for row in active {
            let (a, run) = self.runs.get_mut(&row).unwrap();
            let a = *a;
            let finished = run.poll()?;
            let percent = run.protocol.progress.take();
            let title = run.protocol.title.take();
            if percent.is_some() || title.is_some() {
                self.update_progress(a, percent, title)?;
            }
            if let Some(result) = finished {
                self.finish(a, result)?;
            }
        }
        let budget = self.settings.concurrency.saturating_sub(self.runs.len());
        for _ in 0..budget {
            let Some(&row) = self.waiting.first() else {
                break;
            };
            self.launch(row)?;
        }
        Ok(())
    }
    fn launch(&mut self, row: u64) -> Result<(), Error> {
        let mut j = self.jobs[&row].clone();
        j.status = Status::Launching;
        j.started_ms = Some(now_ms());
        self.save(j.clone())?;
        match Run::start(&self.tool, &self.settings, &j.source) {
            Ok(run) => {
                j.status = Status::Downloading;
                j.process_group = run.receipt();
                self.runs.insert(row, (j.attempt, run));
                self.save(j)
            }
            Err(f) => {
                j.status = Status::Failed;
                j.failure = Some(f);
                j.ended_ms = Some(now_ms());
                self.save(j)
            }
        }
    }
    fn update_progress(
        &mut self,
        a: Attempt,
        p: Option<u8>,
        title: Option<String>,
    ) -> Result<(), Error> {
        let old = self.current(a)?;
        if old.status != Status::Downloading {
            return Err(Error::Stale);
        }
        let mut j = old.clone();
        if let Some(p) = p {
            j.progress = p;
        }
        if let Some(t) = title {
            j.title = t;
        }
        if &j != old {
            self.persist(&j)?;
            let event = Event::Progress {
                attempt: a,
                percent: j.progress,
                title: j.title.clone(),
            };
            self.jobs.insert(a.row, j);
            (self.notify)(event);
        }
        Ok(())
    }
    fn finish(&mut self, a: Attempt, result: Result<(), Failure>) -> Result<(), Error> {
        let mut j = self.current(a)?.clone();
        if j.status != Status::Downloading
            || !self.runs.get(&a.row).is_some_and(|(token, _)| *token == a)
        {
            return Err(Error::Stale);
        }
        let run = self.runs.remove(&a.row).unwrap().1;
        j.process_group = None;
        let result = match result {
            Ok(()) => {
                j.status = Status::Finalizing;
                self.save(j.clone())?;
                run.stage.publish(&j.source, &run.protocol)
            }
            Err(e) => Err(e),
        };
        match result {
            Ok(files) => {
                j.files = files;
                j.progress = 100;
                j.status = Status::Completed;
            }
            Err(f) => {
                j.failure = Some(f);
                j.status = Status::Failed;
            }
        }
        j.ended_ms = Some(now_ms());
        self.save(j)
    }
    /// Host shutdown, **not** a server/listener restart. Reap, then durably
    /// requeue interrupted work under a fresh attempt; never dispatch here.
    pub fn shutdown(&mut self) -> Result<(), Error> {
        match self.mode {
            Mode::Stopped => return Ok(()),
            Mode::Faulted => {
                self.stop_owned()?;
                return Err(Error::Closed);
            }
            Mode::Running => (),
        }
        self.mode = Mode::Faulted;
        let active: Vec<_> = self.runs.values().map(|(a, _)| *a).collect();
        // Quiesce *all* owners first. A failed requeue write must never strand
        // a later worker, and an unresolved stop must not produce a new attempt.
        self.stop_owned()?;
        for a in active {
            let next = self.current(a)?.next_attempt()?;
            self.save(next)?;
        }
        self.mode = Mode::Stopped;
        Ok(())
    }
}
impl<S: Store> Drop for Engine<S> {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod attempt_tests;
