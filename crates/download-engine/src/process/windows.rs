//! An unnamed, non-inheritable, kill-on-close job per attempt. Install the job
//! *at creation*, not after spawn (which would race both helper launch and host death).
use super::{Error, Failure};
use std::{
    ffi::OsStr,
    io::{self, PipeReader, Read},
    mem::{size_of, size_of_val},
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
        process::ExitStatusExt,
    },
    process::{Command, ExitStatus},
    ptr::{null, null_mut},
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::*,
    System::{JobObjects::*, Pipes::PeekNamedPipe, Threading::*},
};

/// No numeric Windows PID/group is evidence that the previous job is empty.
pub(crate) fn absent(_: i32) -> bool {
    false
}

pub(super) struct Group {
    job: OwnedHandle,
    process: OwnedHandle,
    stdout: Pipe,
    stderr: Pipe,
}

fn check(ok: i32) -> io::Result<()> {
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn inheritable(handle: &impl AsRawHandle) -> io::Result<OwnedHandle> {
    let mut copy = null_mut();
    // SAFETY: duplicate a borrowed live handle within this process; on success
    // the returned handle belongs to the caller. Only duplicate stdio, never the job.
    unsafe {
        let me = GetCurrentProcess();
        check(DuplicateHandle(
            me,
            handle.as_raw_handle(),
            me,
            &mut copy,
            0,
            1,
            DUPLICATE_SAME_ACCESS,
        ))?;
        Ok(OwnedHandle::from_raw_handle(copy))
    }
}

struct Pipe {
    reader: PipeReader,
    stopped: bool,
}
impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut available = 0;
        // SAFETY: the handle is owned and this is its sole reader. Only read
        // bytes already present; never block the scheduler waiting for a line.
        let peek = unsafe {
            PeekNamedPipe(
                self.reader.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        };
        if let Err(e) = check(peek) {
            return if e.kind() == io::ErrorKind::BrokenPipe {
                Ok(0)
            } else {
                Err(e)
            };
        }
        let len = buf.len().min(available as usize);
        if len == 0 && !self.stopped {
            return Err(io::ErrorKind::WouldBlock.into());
        }
        if len == 0 {
            return Ok(0);
        }
        self.reader.read(&mut buf[..len])
    }
}

/// Attribute data is borrowed by Windows until DeleteProcThreadAttributeList.
/// Build both entries here so their backing arrays necessarily outlive the list.
struct Attributes<'a> {
    words: Vec<usize>,
    _values: std::marker::PhantomData<&'a [HANDLE]>,
}
impl<'a> Attributes<'a> {
    fn new(job: &'a [HANDLE; 1], stdio: &'a [HANDLE; 3]) -> io::Result<Self> {
        let mut bytes = 0;
        // SAFETY: two-call sizing protocol; the aligned allocation remains stable
        // until Drop. Updates reference the caller's immutable handle arrays.
        unsafe {
            InitializeProcThreadAttributeList(null_mut(), 2, 0, &mut bytes);
            if bytes == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut words = vec![0usize; bytes.div_ceil(size_of::<usize>())];
            let ptr = words.as_mut_ptr().cast();
            check(InitializeProcThreadAttributeList(ptr, 2, 0, &mut bytes))?;
            let list = Self {
                words,
                _values: std::marker::PhantomData,
            };
            for (key, values) in [
                (PROC_THREAD_ATTRIBUTE_JOB_LIST, job.as_slice()),
                (PROC_THREAD_ATTRIBUTE_HANDLE_LIST, stdio.as_slice()),
            ] {
                check(UpdateProcThreadAttribute(
                    ptr,
                    0,
                    key as usize,
                    values.as_ptr().cast(),
                    size_of_val(values),
                    null_mut(),
                    null(),
                ))?;
            }
            Ok(list)
        }
    }
}
impl Drop for Attributes<'_> {
    fn drop(&mut self) {
        // SAFETY: only constructed after successful initialization.
        unsafe { DeleteProcThreadAttributeList(self.words.as_mut_ptr().cast()) };
    }
}

fn wide(s: &OsStr) -> io::Result<Vec<u16>> {
    let mut v: Vec<_> = s.encode_wide().collect();
    if v.contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    v.push(0);
    Ok(v)
}
/// CreateProcessW takes a mutable string, not argv. Quote every argument for
/// the native Windows CRT: double trailing slashes, escape slashes before a quote.
fn command_line(cmd: &Command) -> io::Result<Vec<u16>> {
    const QUOTE: u16 = b'"' as u16;
    const SLASH: u16 = b'\\' as u16;
    let mut line = vec![];
    for arg in std::iter::once(cmd.get_program()).chain(cmd.get_args()) {
        if !line.is_empty() {
            line.push(b' ' as u16);
        }
        line.push(QUOTE);
        let mut slashes = 0;
        for c in arg.encode_wide() {
            match c {
                0 => return Err(io::ErrorKind::InvalidInput.into()),
                SLASH => slashes += 1,
                _ => {
                    line.extend(std::iter::repeat_n(
                        SLASH,
                        if c == QUOTE { 2 * slashes + 1 } else { slashes },
                    ));
                    line.push(c);
                    slashes = 0;
                }
            }
        }
        line.extend(std::iter::repeat_n(SLASH, 2 * slashes));
        line.push(QUOTE);
    }
    line.push(0);
    Ok(line)
}

impl Group {
    pub(super) fn spawn(cmd: Command) -> Result<Self, Failure> {
        Self::create(&cmd).map_err(|e| Failure::Spawn(e.raw_os_error()))
    }
    fn create(cmd: &Command) -> io::Result<Self> {
        let app = wide(cmd.get_program())?;
        let mut line = command_line(cmd)?;
        let cwd = wide(cmd.get_current_dir().expect("Stage sets cwd").as_os_str())?;
        let (out, wo) = io::pipe()?;
        let (err, we) = io::pipe()?;
        let (stdin, no_input) = io::pipe()?;
        drop(no_input); // An immediate EOF, independent of desktop/console handles.
        let input = inheritable(&stdin)?;
        let out_write = inheritable(&wo)?;
        let err_write = inheritable(&we)?;
        let stdio = [
            input.as_raw_handle(),
            out_write.as_raw_handle(),
            err_write.as_raw_handle(),
        ];
        // SAFETY: null security attributes create a non-inheritable handle. All
        // buffers, attribute values and handle owners remain live through creation.
        unsafe {
            let raw = CreateJobObjectW(null(), null());
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            let job = OwnedHandle::from_raw_handle(raw);
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            check(SetInformationJobObject(
                raw,
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            ))?;
            let jobs = [raw];
            let mut attrs = Attributes::new(&jobs, &stdio)?;
            let mut si = STARTUPINFOEXW::default();
            si.StartupInfo.cb = size_of_val(&si) as u32;
            si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
            [
                si.StartupInfo.hStdInput,
                si.StartupInfo.hStdOutput,
                si.StartupInfo.hStdError,
            ] = stdio;
            si.lpAttributeList = attrs.words.as_mut_ptr().cast();
            let mut pi = PROCESS_INFORMATION::default();
            check(CreateProcessW(
                app.as_ptr(),
                line.as_mut_ptr(),
                null(),
                null(),
                1,
                EXTENDED_STARTUPINFO_PRESENT | CREATE_NO_WINDOW,
                null(),
                cwd.as_ptr(),
                (&raw const si).cast(), // points to the entire STARTUPINFOEXW
                &mut pi,
            ))?;
            // No fallible parent-side setup after the child starts.
            drop(OwnedHandle::from_raw_handle(pi.hThread));
            Ok(Self {
                job,
                process: OwnedHandle::from_raw_handle(pi.hProcess),
                stdout: Pipe {
                    reader: out,
                    stopped: false,
                },
                stderr: Pipe {
                    reader: err,
                    stopped: false,
                },
            })
        }
    }
    pub(super) fn receipt(&self) -> Option<i32> {
        None
    }
    pub(super) fn readers(&mut self) -> (&mut impl Read, &mut impl Read) {
        (&mut self.stdout, &mut self.stderr)
    }
    pub(super) fn exited(&self) -> Result<bool, Error> {
        // SAFETY: waiting (including after exit) uses our original leader handle.
        match unsafe { WaitForSingleObject(self.process.as_raw_handle(), 0) } {
            WAIT_OBJECT_0 => Ok(true),
            WAIT_TIMEOUT => Ok(false),
            _ => Err(Error::UnresolvedOwner),
        }
    }
    pub(super) fn stop(&mut self) -> Result<ExitStatus, Error> {
        let job = self.job.as_raw_handle();
        let deadline = Instant::now() + Duration::from_secs(5);
        // SAFETY: the only control target is this live attempt's job handle.
        // Termination can be asynchronous; neither leader exit nor a closed
        // pipe alone establishes that all postprocessors have stopped writing.
        unsafe {
            check(TerminateJobObject(job, 1)).map_err(|_| Error::UnresolvedOwner)?;
            loop {
                let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
                check(QueryInformationJobObject(
                    job,
                    JobObjectBasicAccountingInformation,
                    (&raw mut info).cast(),
                    size_of_val(&info) as u32,
                    null_mut(),
                ))
                .map_err(|_| Error::UnresolvedOwner)?;
                if info.ActiveProcesses == 0 && self.exited()? {
                    break;
                }
                if Instant::now() >= deadline {
                    return Err(Error::UnresolvedOwner);
                }
                std::thread::sleep(Duration::from_millis(2));
            }
            let mut code = 0;
            check(GetExitCodeProcess(self.process.as_raw_handle(), &mut code))
                .map_err(|_| Error::UnresolvedOwner)?;
            self.stdout.stopped = true;
            self.stderr.stopped = true;
            Ok(ExitStatus::from_raw(code))
        }
    }
}
