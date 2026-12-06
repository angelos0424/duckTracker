use crate::{
    Error, Failure, Settings, Source,
    download::{Lines, Protocol, Stage},
};
use std::{path::Path, process::ExitStatus};
#[cfg(unix)]
#[path = "process/unix.rs"]
mod platform;
#[cfg(windows)]
#[path = "process/windows.rs"]
mod platform;
use platform::Group;
pub(crate) use platform::absent;

pub(crate) struct Run {
    group: Group,
    pub stage: Stage,
    out: Lines,
    err: Lines,
    pub protocol: Protocol,
    io_failed: bool,
    status: Option<ExitStatus>,
}
impl Run {
    pub fn start(tool: &Path, s: &Settings, src: &Source) -> Result<Self, Failure> {
        let stage = Stage::prepare(s)?;
        let group = Group::spawn(stage.command(tool, src, s))?;
        // A dropped or faulted owner must not remove files from under a live helper.
        #[cfg(windows)]
        let stage = stage.with_cleanup_disabled();
        Ok(Self {
            group,
            stage,
            out: Lines::default(),
            err: Lines::default(),
            protocol: Protocol::default(),
            io_failed: false,
            status: None,
        })
    }
    pub fn receipt(&self) -> Option<i32> {
        self.group.receipt()
    }
    pub fn stop(&mut self) -> Result<(), Error> {
        if self.status.is_none() {
            self.status = Some(self.group.stop()?);
            #[cfg(windows)]
            self.stage.enable_cleanup();
        }
        Ok(())
    }
    pub fn poll(&mut self) -> Result<Option<Result<(), Failure>>, Error> {
        let (stdout, stderr) = self.group.readers();
        let out = self.out.drain(stdout, &mut self.protocol, true);
        let err = self.err.drain(stderr, &mut self.protocol, false);
        self.io_failed |= out.is_err() || err.is_err();
        if self.status.is_none()
            && (self.io_failed || self.protocol.invalid || self.group.exited()?)
        {
            self.stop()?;
        }
        let Some(status) = self.status else {
            return Ok(None);
        };
        if self.io_failed {
            return Ok(Some(Err(Failure::Read)));
        }
        if self.protocol.invalid {
            return Ok(Some(Err(Failure::Protocol)));
        }
        if !status.success() {
            return Ok(Some(Err(Failure::Exit(status.code()))));
        }
        // Drain the tail after process exit, not just the bytes seen before the exit observation.
        if out.unwrap_or(false) && err.unwrap_or(false) {
            Ok(Some(Ok(())))
        } else {
            Ok(None)
        }
    }
}
