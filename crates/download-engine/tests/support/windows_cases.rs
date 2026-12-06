use super::tool::{BYTES, NAME, TEMPLATE};
use ducktracker_download_engine::*;
use std::{
    env, fs,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::{Duration, Instant},
};
use windows_sys::Win32::{
    Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT},
    System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject},
};

const A: &str = "AAAAAAAAAAA";
const B: &str = "BBBBBBBBBBB";
type E = Engine<DirectoryStore>;
fn open(dir: &Path, exe: &Path) -> Result<E, Error> {
    let mut s = Settings::new(dir.join("저장 폴더"));
    s.template = TEMPLATE.into();
    s.concurrency = 1;
    Engine::open(DirectoryStore::open(dir.join("state"))?, exe, s, |_| ())
}
struct Fixture {
    dir: tempfile::TempDir,
    exe: PathBuf,
}
impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("테스트 & downloader.exe");
        fs::copy(env::current_exe().unwrap(), &exe).unwrap();
        fs::create_dir(dir.path().join("저장 폴더")).unwrap();
        Self { dir, exe }
    }
    fn open(&self) -> E {
        open(self.dir.path(), &self.exe).unwrap()
    }
    fn out(&self) -> PathBuf {
        self.dir.path().join("저장 폴더")
    }
    fn mode(&self, id: &str, mode: &str) {
        fs::write(self.out().join(format!("{id}.mode")), mode).unwrap();
    }
}
fn submit(e: &mut E, id: &str) -> Attempt {
    e.submit(&format!("https://youtu.be/{id}?t=2"), None)
        .unwrap()
        .job
        .attempt
}
fn until(mut done: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !done() {
        assert!(Instant::now() < end, "native fixture timed out");
        thread::sleep(Duration::from_millis(5));
    }
}
fn terminal(e: &mut E, a: Attempt) -> Job {
    until(|| {
        e.tick().unwrap();
        matches!(
            e.job(a.row).unwrap().status,
            Status::Completed | Status::Failed | Status::Cancelled
        )
    });
    e.job(a.row).unwrap().clone()
}
fn process_witness(path: &Path) -> OwnedHandle {
    until(|| path.exists());
    let id = fs::read_to_string(path).unwrap().parse().unwrap();
    // Test-only, observation-only: pin the live process *before* triggering teardown.
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, id);
        assert!(!handle.is_null(), "{}", std::io::Error::last_os_error());
        let h = OwnedHandle::from_raw_handle(handle);
        assert_eq!(WaitForSingleObject(h.as_raw_handle(), 0), WAIT_TIMEOUT);
        h
    }
}
fn tree(f: &Fixture) -> [OwnedHandle; 2] {
    [
        process_witness(&f.out().join("leader.pid")),
        process_witness(&f.out().join("helper.pid")),
    ]
}
fn dead(h: &OwnedHandle, timeout: u32) {
    assert_eq!(
        unsafe { WaitForSingleObject(h.as_raw_handle(), timeout) },
        WAIT_OBJECT_0
    );
}
struct OwnedChild(Child);
impl Drop for OwnedChild {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
fn good(j: Job) {
    assert_eq!(j.status, Status::Completed, "{:?}", j.failure);
    assert_eq!(j.files.len(), 1);
    let file = &j.files[0];
    assert_eq!(file.video_id, j.source.id());
    assert_eq!(
        file.path.file_name().unwrap().to_str().unwrap(),
        NAME.replace(A, j.source.id())
    );
    assert_eq!(file.bytes, BYTES.len() as u64);
    assert_eq!(fs::read(&file.path).unwrap(), BYTES);
    assert_eq!(j.title, "테스트 제목");
}
fn success_and_failures() {
    for (mode, expected) in [
        ("noisy", None),
        ("nonzero", Some(Failure::Exit(Some(23)))),
        ("missing", Some(Failure::InvalidFile)),
        ("outside", Some(Failure::UnsafeOutput)),
        ("alternate-stream", Some(Failure::UnsafeOutput)),
        ("traversal", Some(Failure::UnsafeOutput)),
        ("no-final", Some(Failure::Protocol)),
        ("collision", Some(Failure::Publish)),
    ] {
        let f = Fixture::new();
        let mut e = f.open();
        f.mode(A, mode);
        let dest = f.out().join(NAME);
        if mode == "collision" {
            fs::write(&dest, b"previous").unwrap();
        }
        let a = submit(&mut e, A);
        let b = submit(&mut e, B);
        let j = terminal(&mut e, a);
        if let Some(reason) = expected {
            assert_eq!(j.status, Status::Failed, "mode {mode}");
            assert_eq!(j.failure, Some(reason), "mode {mode}");
            if mode == "collision" {
                assert_eq!(fs::read(dest).unwrap(), b"previous");
            } else {
                assert!(!dest.exists());
            }
        } else {
            good(j);
        }
        good(terminal(&mut e, b));
        assert_eq!(e.active_count(), 0);
    }
}
fn missing_and_no_scripts() {
    let f = Fixture::new();
    for ext in ["bat", "cmd"] {
        assert!(matches!(
            open(f.dir.path(), &f.exe.with_extension(ext)),
            Err(Error::Settings(_))
        ));
    }
    let mut e = open(f.dir.path(), &f.dir.path().join("missing.exe")).unwrap();
    let a = submit(&mut e, A);
    let j = terminal(&mut e, a);
    assert!(matches!(j.failure, Some(Failure::Spawn(Some(_)))));
    assert_eq!(e.active_count(), 0);
}
fn owned_tree(action: &str) {
    let f = Fixture::new();
    f.mode(A, "tree");
    let mut e = f.open();
    let a = submit(&mut e, A);
    let b = submit(&mut e, B);
    e.tick().unwrap();
    let handles = tree(&f);
    until(|| {
        e.tick().unwrap();
        e.job(a.row).unwrap().progress == 47
    });
    assert_eq!(e.job(b.row).unwrap().status, Status::Queued);
    match action {
        "exit" => {
            fs::write(f.out().join("release"), []).unwrap();
            good(terminal(&mut e, a));
        }
        "cancel" => {
            e.cancel(a).unwrap();
            assert_eq!(e.job(a.row).unwrap().status, Status::Cancelled);
        }
        "shutdown" => {
            e.shutdown().unwrap();
            assert_eq!(e.active_count(), 0);
        }
        "drop" => {
            drop(e);
            e = f.open();
        }
        _ => unreachable!(),
    }
    for h in &handles {
        dead(h, 0);
    }
    if action == "shutdown" {
        drop(e);
        e = f.open();
    }
    if matches!(action, "shutdown" | "drop") {
        assert_eq!(e.job(a.row).unwrap().status, Status::Queued);
        assert_eq!(e.job(a.row).unwrap().attempt.generation, a.generation + 1);
        f.mode(A, "ok");
        good(terminal(&mut e, a));
    }
    good(terminal(&mut e, b));
}
pub(super) fn crash_owner() {
    let dir = PathBuf::from(env::args_os().nth(2).unwrap());
    let mut e = open(&dir, &env::current_exe().unwrap()).unwrap();
    submit(&mut e, A);
    e.tick().unwrap();
    fs::write(dir.join("launched"), []).unwrap();
    thread::sleep(Duration::from_secs(45));
}
fn parent_death_and_recovery() {
    let f = Fixture::new();
    f.mode(A, "tree");
    let mut control = OwnedChild(
        Command::new(&f.exe)
            .arg("--helper")
            .arg(f.dir.path().join("control.pid"))
            .spawn()
            .unwrap(),
    );
    let mut parent = OwnedChild(
        Command::new(&f.exe)
            .arg("--owner")
            .arg(f.dir.path())
            .spawn()
            .unwrap(),
    );
    until(|| f.dir.path().join("launched").exists());
    let handles = tree(&f);
    parent.0.kill().unwrap();
    parent.0.wait().unwrap(); // no Rust Drop in the parent
    for h in &handles {
        dead(h, 5000);
    }
    assert!(matches!(
        open(f.dir.path(), &f.exe),
        Err(Error::UnresolvedOwner)
    ));
    let state = f.dir.path().join("state");
    for st in [Status::Downloading, Status::Cancelling, Status::Launching] {
        let mut store = DirectoryStore::open(&state).unwrap();
        let mut j = store.load().unwrap().pop().unwrap();
        j.status = st;
        j.process_group = Some(control.0.id() as i32); // stale foreign receipt must never be signalled
        store.save(&j).unwrap();
        drop(store);
        assert!(matches!(
            open(f.dir.path(), &f.exe),
            Err(Error::UnresolvedOwner)
        ));
        assert_eq!(control.0.try_wait().unwrap(), None);
        assert_eq!(
            DirectoryStore::open(&state).unwrap().load().unwrap(),
            vec![j]
        );
    }
}
pub(super) fn suite() {
    println!(
        "Windows worker: actual executable, argv, protocol, publication, failure and next slot"
    );
    success_and_failures();
    missing_and_no_scripts();
    for action in ["exit", "cancel", "shutdown", "drop"] {
        println!("Windows worker: {action} with live descendant");
        owned_tree(action);
    }
    println!("Windows worker: hard parent death and conservative recovery");
    parent_death_and_recovery();
    println!("Windows worker suite passed");
}
