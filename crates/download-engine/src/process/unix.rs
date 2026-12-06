use crate::{Error, Failure};
use rustix::{
    fs::{OFlags, fcntl_getfl, fcntl_setfl},
    io::Errno,
    process::{self, Pid, Signal, WaitId, WaitIdOptions},
};
use std::{
    io,
    os::unix::process::CommandExt,
    process::{Child, Command, ExitStatus},
};

/// The leader remains waitable until the entire group has been signalled. Never
/// signal a group retrieved from disk or after reaping its leader.
pub(super) struct Group {
    child: Child,
    id: Pid,
    reaped: bool,
}
impl Group {
    pub(super) fn exited(&self) -> Result<bool, Error> {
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
    pub(super) fn stop(&mut self) -> Result<ExitStatus, Error> {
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

impl Group {
    pub(super) fn spawn(mut command: Command) -> Result<Self, Failure> {
        let child = command
            .process_group(0)
            .spawn()
            .map_err(|e| Failure::Spawn(e.raw_os_error()))?;
        let id = Pid::from_child(&child);
        let group = Self {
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
        Ok(group)
    }
    pub(super) fn receipt(&self) -> Option<i32> {
        Some(self.id.as_raw_pid())
    }
    pub(super) fn readers(&mut self) -> (&mut impl io::Read, &mut impl io::Read) {
        (
            self.child.stdout.as_mut().unwrap(),
            self.child.stderr.as_mut().unwrap(),
        )
    }
}
