use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

#[test]
fn old_completion_after_retry_cannot_remove_new_owner_or_free_slot() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("fixture");
    fs::write(&tool, "#!/bin/sh\nexec sleep 30\n").unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let store = DirectoryStore::open(dir.path().join("state")).unwrap();
    let mut s = Settings::new(dir.path().join("out"));
    s.concurrency = 1;
    let mut e = Engine::open(store, tool, s, |_| ()).unwrap();
    let a = e
        .submit("https://youtu.be/AAAAAAAAAAA", None)
        .unwrap()
        .job
        .attempt;
    e.tick().unwrap();
    e.cancel(a).unwrap();
    let next = e.retry(a).unwrap();
    let b = e
        .submit("https://youtu.be/BBBBBBBBBBB", None)
        .unwrap()
        .job
        .attempt;
    e.tick().unwrap();
    let current = e.job(a.row).unwrap().clone();
    assert_eq!(current.attempt, next);
    assert_eq!(current.status, Status::Downloading);
    assert_eq!(e.finish(a, Err(Failure::Exit(Some(1)))), Err(Error::Stale));
    assert_eq!(e.finish(a, Ok(())), Err(Error::Stale));
    assert_eq!(e.update_progress(a, Some(90), None), Err(Error::Stale));
    e.tick().unwrap();
    assert_eq!(e.active_count(), 1);
    assert_eq!(e.job(next.row), Some(&current));
    assert_eq!(e.job(b.row).unwrap().status, Status::Queued);
}
