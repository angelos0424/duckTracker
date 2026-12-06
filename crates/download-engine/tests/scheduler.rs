#![cfg(any(target_os = "linux", target_os = "macos"))]
use ducktracker_download_engine::*;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;
const A: &str = "AAAAAAAAAAA";
const B: &str = "BBBBBBBBBBB";
const C: &str = "CCCCCCCCCCC";
type E = Engine<DirectoryStore>;
struct Fixture {
    root: TempDir,
    tool: PathBuf,
    settings: Settings,
    events: Arc<Mutex<Vec<Event>>>,
}
impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let tool = root.path().join("test downloader");
        fs::write(&tool, include_bytes!("fake_yt_dlp.py")).unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
        let mut settings = Settings::new(root.path().join("저장 폴더"));
        settings.concurrency = 1;
        Self {
            root,
            tool,
            settings,
            events: Arc::default(),
        }
    }
    fn config(&self) -> PathBuf {
        self.root.path().join("state")
    }
    fn open(&self) -> Result<E, Error> {
        let events = self.events.clone();
        Engine::open(
            DirectoryStore::open(self.config())?,
            &self.tool,
            self.settings.clone(),
            move |e| events.lock().unwrap().push(e),
        )
    }
    fn mark(&self, key: &str, suffix: &str) -> PathBuf {
        self.root.path().join(format!("{key}.{suffix}"))
    }
    fn mode(&self, key: &str, mode: &str) {
        fs::write(self.mark(key, "mode"), mode).unwrap()
    }
    fn release(&self, key: &str) {
        fs::write(self.mark(key, "release"), []).unwrap()
    }
    fn runs(&self, key: &str) -> Vec<Vec<String>> {
        fs::read_to_string(self.mark(key, "runs"))
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }
    fn terminal_events(&self, a: Attempt, status: Status) -> usize {
        self.events
            .lock()
            .unwrap()
            .iter()
            .filter(|e| matches!(e,Event::Changed(j) if j.attempt==a && j.status==status))
            .count()
    }
}
fn submit(e: &mut E, id: &str) -> Attempt {
    e.submit(&format!("https://youtu.be/{id}"), Some(id))
        .unwrap()
        .job
        .attempt
}
fn until(e: &mut E, done: impl Fn(&E) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        e.tick().unwrap();
        if done(e) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "jobs: {:?}",
            e.jobs().collect::<Vec<_>>()
        );
        thread::sleep(Duration::from_millis(4));
    }
}
fn status(e: &mut E, a: Attempt, st: Status) {
    until(e, |e| e.job(a.row).unwrap().status == st)
}
fn opt<'a>(args: &'a [String], name: &str) -> &'a str {
    &args[1 + args.iter().position(|a| a == name).unwrap()]
}

#[test]
fn concurrency_reduction_does_not_evict_active_processes_or_admit_a_third() {
    let f = Fixture::new();
    f.mode(A, "hold");
    f.mode(B, "hold");
    let mut e = f.open().unwrap();
    let mut s = e.settings().clone();
    s.concurrency = 2;
    e.apply_settings(s.clone()).unwrap();
    let a = submit(&mut e, A);
    let b = submit(&mut e, B);
    let c = submit(&mut e, C);
    until(&mut e, |_| {
        f.mark(A, "ready").exists() && f.mark(B, "ready").exists()
    });
    assert_eq!(e.active_count(), 2);
    assert_ne!(
        e.job(a.row).unwrap().process_group,
        e.job(b.row).unwrap().process_group
    );
    assert_eq!(e.job(c.row).unwrap().status, Status::Queued);
    s.concurrency = 1;
    e.apply_settings(s).unwrap();
    f.release(A);
    status(&mut e, a, Status::Completed);
    assert_eq!(e.active_count(), 1);
    assert!(f.runs(C).is_empty());
    e.cancel(b).unwrap();
    status(&mut e, c, Status::Completed);
    assert_eq!(f.runs(C).len(), 1);
}

#[test]
fn bounded_queue_still_allows_idempotent_receipts_when_full() {
    let f = Fixture::new();
    let mut e = f.open().unwrap();
    for n in 0..256 {
        submit(&mut e, &format!("{n:011}"));
    }
    assert_eq!(
        e.submit("https://youtu.be/ABCDEFGHIJK", None),
        Err(Error::Full)
    );
    assert!(
        e.submit("https://youtu.be/00000000000", None)
            .unwrap()
            .existing
    );
    assert_eq!(e.jobs().count(), 256);
    assert_eq!(e.active_count(), 0);
}

#[test]
fn validate_canonicalize_and_reject_before_side_effects() {
    let f = Fixture::new();
    let mut e = f.open().unwrap();
    for url in [
        "http://youtu.be/AAAAAAAAAAA?t=1",
        "https://youtube.com/watch?feature=ignored&v=AAAAAAAAAAA&list=PL1",
        "https://www.youtube.com/embed/AAAAAAAAAAA",
        "https://m.youtube.com/shorts/AAAAAAAAAAA",
    ] {
        assert_eq!(
            Source::parse(url).unwrap().canonical_url(),
            "https://www.youtube.com/watch?v=AAAAAAAAAAA"
        );
    }
    for url in [
        "file:///etc/passwd",
        "https://youtube.com.example.com/watch?v=AAAAAAAAAAA",
        "https://youtube.com@elsewhere.invalid/watch?v=AAAAAAAAAAA",
        "https://localhost/watch?v=AAAAAAAAAAA",
        "https://youtu.be/AAAAAAAAAAA/extra",
        "https://youtube.com/watch?v=AAAAAAAAAAA&v=BBBBBBBBBBB",
        "https://youtube.com:8443/watch?v=AAAAAAAAAAA",
        "https://youtube.com/playlist?list=..%2F..",
        "--exec",
    ] {
        assert_eq!(e.submit(url, None), Err(Error::InvalidUrl));
    }
    assert_eq!(
        e.submit("https://youtu.be/AAAAAAAAAAA", Some(B)),
        Err(Error::IdMismatch)
    );
    for t in [
        "../%(id)s.%(ext)s",
        "/tmp/x.%(ext)s",
        "aux:%(id)s.%(ext)s",
        "%(url)s.%(ext)s",
        "--exec",
        "%(id)s\\x.%(ext)s",
        "$HOME.%(ext)s",
    ] {
        let mut s = e.settings().clone();
        s.template = t.into();
        assert!(matches!(e.apply_settings(s), Err(Error::Settings(_))))
    }
    assert_eq!(e.jobs().count(), 0);
    assert_eq!(e.active_count(), 0);
    assert!(!f.settings.destination.exists());
}
#[test]
fn same_job_across_clients_and_listener_replacement() {
    struct Listener<'a>(&'a mut E);
    impl Listener<'_> {
        fn request(&mut self, url: &str) -> Receipt {
            self.0.submit(url, Some(A)).unwrap()
        }
    }
    let f = Fixture::new();
    f.mode(A, "hold");
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    let queued = Listener(&mut e).request("https://youtube.com/shorts/AAAAAAAAAAA");
    assert!(queued.existing);
    assert_eq!(queued.job.attempt, a);
    until(&mut e, |e| {
        f.mark(A, "ready").exists() && e.job(a.row).unwrap().progress == 43
    });
    let current = e.job(a.row).unwrap().clone();
    let count = f.events.lock().unwrap().len();
    let dup = Listener(&mut e).request("https://youtube.com/embed/AAAAAAAAAAA");
    assert_eq!(
        dup,
        Receipt {
            job: current,
            existing: true
        }
    );
    assert_eq!(f.events.lock().unwrap().len(), count);
    assert!(matches!(f.open(), Err(Error::Busy)));
    f.release(A);
    status(&mut e, a, Status::Completed);
    let job = e.job(a.row).unwrap();
    assert_eq!(job.title, "테스트 제목");
    assert_eq!(job.files.len(), 1);
    let path = f
        .settings
        .destination
        .join("[creator] 한글 제목 [AAAAAAAAAAA].mp4");
    assert_eq!(job.files[0].path, path);
    assert_eq!(fs::read(&path).unwrap(), b"synthetic merged fixture");
    assert_eq!(job.files[0].bytes, fs::metadata(path).unwrap().len());
    assert_eq!(submit(&mut e, A), a);
    assert_eq!(f.runs(A).len(), 1);
    assert_eq!(f.terminal_events(a, Status::Completed), 1);
    assert_eq!(f.terminal_events(a, Status::Failed), 0);
    let args = &f.runs(A)[0];
    assert_eq!(
        &args[args.len() - 2..],
        ["--", "https://www.youtube.com/watch?v=AAAAAAAAAAA"]
    );
    for v in [
        "--ignore-config",
        "--no-plugin-dirs",
        "--no-playlist",
        "after_move:DT_FINAL\t%(id)j\t%(filepath)j",
    ] {
        assert!(args.iter().any(|x| x == v));
    }
}
#[test]
fn validation_and_nonzero_failures_release_one_slot_exactly_once() {
    let mut cases = vec![
        ("missing", Failure::InvalidFile),
        ("empty", Failure::InvalidFile),
        ("directory", Failure::InvalidFile),
        ("outside", Failure::UnsafeOutput),
        ("symlink", Failure::UnsafeOutput),
        ("partial", Failure::UnsafeOutput),
        ("duplicate-final", Failure::Protocol),
        ("no-final", Failure::Protocol),
        ("exit", Failure::Exit(Some(23))),
    ];
    // A root process can read mode 000, so a permissions denial cannot be asserted there.
    if rustix::process::getuid().as_raw() != 0 {
        cases.push(("unreadable", Failure::InvalidFile));
    }
    for (mode, fail) in cases {
        let f = Fixture::new();
        fs::write(f.root.path().join("outside.mp4"), b"preserve").unwrap();
        f.mode(A, mode);
        let mut e = f.open().unwrap();
        let a = submit(&mut e, A);
        let b = submit(&mut e, B);
        status(&mut e, b, Status::Completed);
        let j = e.job(a.row).unwrap();
        assert_eq!(j.failure, Some(fail), "{mode}");
        assert_eq!(j.status, Status::Failed);
        assert!(j.files.is_empty());
        assert_eq!(f.terminal_events(a, Status::Completed), 0);
        assert_eq!(f.terminal_events(a, Status::Failed), 1);
        assert_eq!(f.runs(A).len(), 1);
        assert_eq!(f.runs(B).len(), 1);
        assert_eq!(e.active_count(), 0);
        assert_eq!(
            fs::read(f.root.path().join("outside.mp4")).unwrap(),
            b"preserve"
        );
    }
}
#[test]
fn retry_preserves_row_fences_stale_generation_and_resets_failure() {
    let f = Fixture::new();
    f.mode(A, "exit");
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    status(&mut e, a, Status::Failed);
    assert_eq!(submit(&mut e, A), a);
    f.mode(A, "hold");
    let retry = e.retry(a).unwrap();
    assert_eq!(retry.row, a.row);
    assert_eq!(retry.generation, a.generation + 1);
    let queued = e.job(a.row).unwrap();
    assert!(queued.failure.is_none());
    assert_eq!(queued.progress, 0);
    until(&mut e, |e| e.job(a.row).unwrap().progress == 43);
    assert_eq!(e.cancel(a), Err(Error::Stale));
    assert_eq!(e.active_count(), 1);
    f.release(A);
    status(&mut e, retry, Status::Completed);
    assert_eq!(f.runs(A).len(), 2);
}
#[test]
fn settings_snapshot_at_dispatch_persists_and_does_not_interrupt() {
    let f = Fixture::new();
    f.mode(A, "hold");
    f.mode(B, "hold");
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    let b = submit(&mut e, B);
    let c = submit(&mut e, C);
    until(&mut e, |_| f.mark(A, "ready").exists());
    let mut s = e.settings().clone();
    s.quality = Quality::P720;
    e.apply_settings(s.clone()).unwrap();
    f.release(A);
    until(&mut e, |_| f.mark(B, "ready").exists());
    assert_eq!(e.job(a.row).unwrap().status, Status::Completed);
    assert_eq!(e.job(c.row).unwrap().status, Status::Queued);
    s.template = "한글 custom %(id)s.%(ext)s".into();
    e.apply_settings(s.clone()).unwrap();
    f.release(B);
    status(&mut e, c, Status::Completed);
    for (key, qual, template) in [
        (A, Quality::Best, &f.settings.template),
        (B, Quality::P720, &f.settings.template),
        (C, Quality::P720, &s.template),
    ] {
        let args = &f.runs(key)[0];
        assert_eq!(opt(args, "-f"), qual.format());
        assert_eq!(opt(args, "-o"), template);
    }
    assert_eq!(e.job(b.row).unwrap().files.len(), 1);
    assert!(
        e.job(c.row).unwrap().files[0]
            .path
            .ends_with("한글 custom CCCCCCCCCCC.mp4")
    );
    drop(e);
    let e = f.open().unwrap();
    assert_eq!(e.settings(), &s);
}
fn pid(path: &Path) -> u32 {
    fs::read_to_string(path).unwrap().trim().parse().unwrap()
}
#[cfg(target_os = "linux")]
fn live(pid: u32) -> bool {
    match fs::read_to_string(format!("/proc/{pid}/stat")) {
        Ok(s) => !s.rsplit_once(')').unwrap().1.trim_start().starts_with('Z'),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(e) => panic!("{e}"),
    }
}
#[test]
#[cfg(target_os = "linux")]
fn cancellation_reaps_leader_and_stops_helper_never_resumes_cancelled() {
    let f = Fixture::new();
    f.mode(A, "tree");
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    let b = submit(&mut e, B);
    let c = submit(&mut e, C);
    until(&mut e, |_| f.mark(A, "ready").exists());
    let leader = pid(&f.mark(A, "ready"));
    let helper = pid(&f.mark(A, "child"));
    assert!(live(leader) && live(helper));
    e.cancel(b).unwrap();
    e.cancel(a).unwrap();
    assert!(!Path::new(&format!("/proc/{leader}")).exists());
    until(&mut e, |e| {
        !live(helper) && e.job(c.row).unwrap().status == Status::Completed
    });
    drop(e);
    let mut e = f.open().unwrap();
    e.tick().unwrap();
    assert_eq!(e.active_count(), 0);
    assert_eq!(e.job(a.row).unwrap().status, Status::Cancelled);
    assert_eq!(e.job(b.row).unwrap().status, Status::Cancelled);
    assert_eq!(f.runs(A).len(), 1);
    assert_eq!(f.runs(B).len(), 0);
    assert_eq!(f.runs(C).len(), 1);
}
#[test]
fn shutdown_reopen_one_recovery_then_terminal_reopen_no_replay() {
    let f = Fixture::new();
    f.mode(A, "hold");
    let mut e = f.open().unwrap();
    let old = submit(&mut e, A);
    let b = submit(&mut e, B);
    until(&mut e, |_| f.mark(A, "ready").exists());
    e.shutdown().unwrap();
    assert_eq!(e.tick(), Err(Error::Closed));
    assert_eq!(e.active_count(), 0);
    drop(e);
    f.mode(A, "ok");
    let mut e = f.open().unwrap();
    let a = e.job(old.row).unwrap().attempt;
    assert_eq!(a.generation, old.generation + 1);
    assert_eq!(submit(&mut e, A), a);
    status(&mut e, b, Status::Completed);
    assert_eq!(e.job(a.row).unwrap().status, Status::Completed);
    drop(e);
    let mut e = f.open().unwrap();
    e.tick().unwrap();
    assert_eq!(e.active_count(), 0);
    assert_eq!(f.runs(A).len(), 2);
    assert_eq!(f.runs(B).len(), 1);
}
#[cfg(target_os = "linux")]
#[test]
fn uncertain_wait_retains_handle_but_does_not_strand_other_runs() {
    use rustix::process::{Pid, WaitOptions, waitpid};
    let mut f = Fixture::new();
    f.settings.concurrency = 2;
    f.mode(A, "hold");
    f.mode(B, "hold");
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    let b = submit(&mut e, B);
    let c = submit(&mut e, C);
    until(&mut e, |_| {
        f.mark(A, "ready").exists() && f.mark(B, "ready").exists()
    });
    // Simulate an embedding host stealing *only this test child's* exit status.
    // The original group can no longer be safely signalled. Do not use wait(-1).
    let leader = Pid::from_raw(e.job(a.row).unwrap().process_group.unwrap()).unwrap();
    let uncertain_stage = fs::read_link(format!("/proc/{}/cwd", leader.as_raw_pid())).unwrap();
    let other = pid(&f.mark(B, "ready"));
    assert!(live(other));
    f.release(A);
    assert_eq!(
        waitpid(Some(leader), WaitOptions::empty())
            .unwrap()
            .unwrap()
            .0,
        leader
    );
    for _ in 0..2 {
        assert_eq!(e.tick(), Err(Error::UnresolvedOwner));
        assert_eq!(e.shutdown(), Err(Error::UnresolvedOwner));
        assert_eq!(e.active_count(), 1);
        assert!(!live(other));
        assert_eq!(e.job(a.row).unwrap().status, Status::Downloading);
        assert_eq!(e.job(b.row).unwrap().status, Status::Downloading);
        assert_eq!(e.job(c.row).unwrap().status, Status::Queued);
        assert!(f.runs(C).is_empty());
    }
    drop(e);
    assert!(uncertain_stage.is_dir()); // Drop must not assume helpers stopped.
}

#[test]
fn recover_legacy_pending_queued_and_confirmed_absent_only() {
    let f = Fixture::new();
    let mut s = DirectoryStore::open(f.config()).unwrap();
    for (i, id, state) in [
        (7, A, Status::Pending),
        (8, B, Status::Queued),
        (9, C, Status::Downloading),
    ] {
        let mut j = Job::queued(i, Source::Video(id.into()));
        j.status = state;
        if state == Status::Downloading {
            j.process_group = Some(i32::MAX)
        }
        s.save(&j).unwrap();
    }
    drop(s);
    let mut e = f.open().unwrap();
    let c = e.job(9).unwrap().attempt;
    assert_eq!(c.generation, 2);
    status(&mut e, c, Status::Completed);
    for k in [A, B, C] {
        assert_eq!(f.runs(k).len(), 1)
    }
}
#[test]
fn unknown_or_still_live_group_blocks_all_recovery_without_signalling() {
    for (state, group) in [
        (Status::Launching, None),
        (Status::Downloading, None),
        (
            Status::Downloading,
            Some(rustix::process::getpgrp().as_raw_pid()),
        ),
    ] {
        let f = Fixture::new();
        let mut s = DirectoryStore::open(f.config()).unwrap();
        let mut j = Job::queued(1, Source::Video(A.into()));
        j.status = state;
        j.process_group = group;
        s.save(&j).unwrap();
        drop(s);
        assert!(matches!(f.open(), Err(Error::UnresolvedOwner)));
        assert_eq!(f.runs(A).len(), 0);
    }
}
#[test]
fn missing_executable_destination_and_settings_write_fail_visibly() {
    let f = Fixture::new();
    fs::remove_file(&f.tool).unwrap();
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    let b = submit(&mut e, B);
    status(&mut e, b, Status::Failed);
    assert!(matches!(
        e.job(a.row).unwrap().failure,
        Some(Failure::Spawn(_))
    ));
    let mut s = e.settings().clone();
    s.destination = f.root.path().join("not-a-directory");
    fs::write(&s.destination, b"preserve").unwrap();
    e.apply_settings(s.clone()).unwrap();
    let c = submit(&mut e, C);
    status(&mut e, c, Status::Failed);
    assert_eq!(e.job(c.row).unwrap().failure, Some(Failure::Destination));
    fs::rename(
        f.config().join("settings.json"),
        f.config().join("old-settings"),
    )
    .unwrap();
    fs::create_dir(f.config().join("settings.json")).unwrap();
    let mut bad = s.clone();
    bad.quality = Quality::P480;
    assert!(matches!(e.apply_settings(bad), Err(Error::Storage(_))));
    assert_eq!(e.settings(), &s);
    assert_eq!(e.tick(), Err(Error::Closed));
}
#[test]
fn no_overwrite_on_existing_destination_even_if_file_is_nonempty() {
    let f = Fixture::new();
    fs::create_dir_all(&f.settings.destination).unwrap();
    let file = f
        .settings
        .destination
        .join("[creator] 한글 제목 [AAAAAAAAAAA].mp4");
    fs::write(&file, b"previous user file").unwrap();
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    status(&mut e, a, Status::Failed);
    assert_eq!(e.job(a.row).unwrap().failure, Some(Failure::Publish));
    assert_eq!(fs::read(file).unwrap(), b"previous user file");
}
#[test]
fn playlist_verifies_each_member_and_never_completes_a_partial_list() {
    for (mode, outcome) in [
        ("ok", Status::Completed),
        ("playlist-missing", Status::Failed),
    ] {
        let f = Fixture::new();
        f.mode("PL_Test", mode);
        let mut e = f.open().unwrap();
        let p = e
            .submit("https://youtube.com/playlist?list=PL_Test", Some("PL_Test"))
            .unwrap()
            .job
            .attempt;
        status(&mut e, p, outcome);
        let j = e.job(p.row).unwrap();
        assert!(f.runs("PL_Test")[0].iter().any(|a| a == "--yes-playlist"));
        if outcome == Status::Completed {
            assert_eq!(
                j.files
                    .iter()
                    .map(|a| a.video_id.as_str())
                    .collect::<Vec<_>>(),
                [A, B]
            );
        } else {
            assert!(j.files.is_empty());
            assert_eq!(j.failure, Some(Failure::InvalidFile));
        }
    }
}
#[test]
#[cfg(target_os = "linux")]
fn crash_reopen_fences_surviving_process_then_recovers_once() {
    let f = Fixture::new();
    f.mode(A, "hold");
    let result = std::process::Command::new("python3")
        .arg(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/crash_fixture.py"
        ))
        .arg(std::env::current_exe().unwrap())
        .arg(f.root.path())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "stdout={} stderr={}",
        String::from_utf8_lossy(&result.stdout),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(target_os = "linux")]
#[test]
#[ignore = "child entry point driven by crash_reopen_fences_surviving_process_then_recovers_once"]
fn crash_helper() {
    let root = PathBuf::from(std::env::var_os("DT_TEST_ROOT").unwrap());
    let engine = Engine::open(
        DirectoryStore::open(root.join("state")).unwrap(),
        root.join("test downloader"),
        Settings::new(root.join("out")),
        |_| (),
    );
    match std::env::var("DT_TEST_ROLE").unwrap().as_str() {
        "blocked" => assert!(matches!(engine, Err(Error::UnresolvedOwner))),
        "owner" => {
            let mut e = engine.unwrap();
            submit(&mut e, A);
            let until = Instant::now() + Duration::from_secs(20);
            while Instant::now() < until {
                e.tick().unwrap();
                thread::sleep(Duration::from_millis(10))
            }
            panic!("parent never interrupted owner")
        }
        "recover" => {
            let mut e = engine.unwrap();
            let a = submit(&mut e, A);
            assert_eq!(a.generation, 2);
            status(&mut e, a, Status::Completed)
        }
        "terminal" => {
            let mut e = engine.unwrap();
            let a = submit(&mut e, A);
            assert_eq!(a.generation, 2);
            e.tick().unwrap();
            assert_eq!(e.job(a.row).unwrap().status, Status::Completed);
            assert_eq!(e.active_count(), 0)
        }
        _ => panic!("unknown test role"),
    }
}

#[test]
fn noisy_both_pipes_do_not_block_other_jobs_or_lose_final_record() {
    let f = Fixture::new();
    f.mode(A, "noisy");
    let mut e = f.open().unwrap();
    let a = submit(&mut e, A);
    status(&mut e, a, Status::Completed);
    assert_eq!(e.job(a.row).unwrap().files.len(), 1);
}
