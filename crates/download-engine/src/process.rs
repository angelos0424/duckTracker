use crate::{
    Error, Failure, Settings, Source,
    download::{Lines, Protocol, Stage},
};
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    io::Errno,
    process::{self, Pid, Signal, WaitId, WaitIdOptions},
};
use std::{
    io,
    os::unix::process::CommandExt,
    path::Path,
    process::{Child, ExitStatus},
};

/// The leader remains waitable until the entire group has been signalled. Never
/// signal a group retrieved from disk or after reaping its leader.
struct Group {
    child: Child,
    id: Pid,
    reaped: bool,
}
impl Group {
    fn exited(&self) -> Result<bool, Error> {
        loop {
            match process::waitid(
                WaitId::Pid(self.id),
                WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT,
            ) {
                Ok(v) => return Ok(v.is_some()),
                Err(Errno::INTR) => continue,
                Err(_) => return Err(Error::UnresolvedOwner),
            }
        }
    }
    fn stop(&mut self) -> Result<ExitStatus, Error> {
        if !self.reaped {
            // The integrating application must not steal child waits or ignore SIGCHLD.
            self.exited()?;
            match process::kill_process_group(self.id, Signal::KILL) {
                Ok(()) | Err(Errno::SRCH) => (),
                Err(_) => return Err(Error::UnresolvedOwner),
            }
        }
        let status = self.child.wait().map_err(|_| Error::UnresolvedOwner)?;
        self.reaped = true;
        Ok(status)
    }
}
impl Drop for Group {
    fn drop(&mut self) {
        if !self.reaped {
            let _ = self.stop();
        }
    }
}

pub(crate) fn absent(id: i32) -> bool {
    id > 1
        && Pid::from_raw(id)
            .is_some_and(|p| matches!(process::test_kill_process_group(p), Err(Errno::SRCH)))
}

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
        let child = stage
            .command(tool, src, s)
            .process_group(0)
            .spawn()
            .map_err(|e| Failure::Spawn(e.raw_os_error()))?;
        let id = Pid::from_child(&child);
        let group = Group {
            child,
            id,
            reaped: false,
        };
        fn nonblocking(fd: &impl std::os::fd::AsFd) -> io::Result<()> {
            Ok(fcntl_setfl(fd, fcntl_getfl(fd)? | OFlags::NONBLOCK)?)
        }
        nonblocking(group.child.stdout.as_ref().unwrap())
            .and_then(|_| nonblocking(group.child.stderr.as_ref().unwrap()))
            .map_err(|_| Failure::Read)?;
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
    pub fn id(&self) -> i32 {
        self.group.id.as_raw_pid()
    }
    pub fn stop(&mut self) -> Result<(), Error> {
        self.group.stop().map(|_| ())
    }
    pub fn poll(&mut self) -> Result<Option<Result<(), Failure>>, Error> {
        let out = self.out.drain(
            self.group.child.stdout.as_mut().unwrap(),
            &mut self.protocol,
            true,
        );
        let err = self.err.drain(
            self.group.child.stderr.as_mut().unwrap(),
            &mut self.protocol,
            false,
        );
        self.io_failed |= out.is_err() || err.is_err();
        if self.status.is_none()
            && (self.io_failed || self.protocol.invalid || self.group.exited()?)
        {
            self.status = Some(self.group.stop()?);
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
        // Drain the tail after process exit, not just the bytes seen before waitid.
        if out.unwrap_or(false) && err.unwrap_or(false) {
            Ok(Some(Ok(())))
        } else {
            Ok(None)
        }
    }
}
