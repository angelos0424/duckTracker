use super::*;
use ducktracker::history::{Admission, DB_NAME, Outcome};
use rusqlite::Connection;
use tempfile::tempdir;

#[test]
fn clipboard_is_a_scoped_draft_not_an_admission() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let (mut app, _) = App::boot(dir.path().into());
    let url = "https://youtu.be/AAAAAAAAAAA".to_owned();
    let _ = app.dispatch(Message::Add);
    let first = app.input_generation;
    let _ = app.dispatch(Message::Clipboard(
        first,
        Some("not a supported link".into()),
    ));
    assert!(app.url.is_empty());
    let _ = app.dispatch(Message::Clipboard(first, Some(url.clone())));
    assert_eq!(app.url, url);
    assert_eq!(app.page.as_ref().unwrap().total, 0);
    let _ = app.dispatch(Message::Paste);
    let old = app.input_generation;
    app.update(Message::Input("typed".into()));
    let _ = app.dispatch(Message::Clipboard(old, Some(url.clone())));
    assert_eq!(app.url, "typed");
    let _ = app.dispatch(Message::CancelInput);
    let _ = app.dispatch(Message::Clipboard(old, Some(url)));
    assert!(!app.input_open && app.url.is_empty());
    let _ = app.dispatch(Message::Submit);
    assert!(app.adapter.unwrap().current().unwrap().is_empty());
    Ok(())
}

#[test]
fn first_page_navigation_refresh_and_external_progress_use_the_real_store() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let writer = HistoryStore::open(dir.path())?;
    for i in 0..45 {
        writer.mark_checked(&format!("c{i}"), "https://example.invalid/check")?;
    }
    writer.admit("outside", "u", Admission::Queued)?;
    let id = writer.by_url_id("outside")?.unwrap().id;
    let mut app = App::open(dir.path().into());
    assert_eq!(app.tab, Tab::Downloads);
    assert_eq!(app.page.as_ref().unwrap().rows.len(), 10);
    app.update(Message::Size(5));
    app.update(Message::Next);
    let before = app.page.as_ref().unwrap().rows.clone();
    assert_eq!(before.len(), 5);
    assert!(!before.iter().any(|r| r.id == id));
    writer.begin_download(id)?;
    writer.progress(id, 12.5, Some("real progress"))?;
    app.update(Message::Poll);
    let p = app.page.as_ref().unwrap();
    assert_eq!(p.rows, before);
    assert_eq!(p.counts[&Status::Downloading], 1);
    assert!(!p.counts.contains_key(&Status::Queued));
    app.update(Message::Filter(Some(Status::Downloading)));
    assert_eq!(app.query.index, 0);
    assert_eq!(app.page.as_ref().unwrap().rows[0].progress, Some(12.5));
    writer.progress(id, 40.5, None)?;
    app.update(Message::Poll);
    assert_eq!(app.page.as_ref().unwrap().rows[0].progress, Some(40.5));
    app.update(Message::Settings);
    assert_eq!(app.tab, Tab::Settings);
    writer.finish(id, Outcome::Failed("fixture"))?;
    app.update(Message::Downloads);
    assert_eq!(app.tab, Tab::Downloads);
    assert!(app.page.as_ref().unwrap().rows.is_empty());
    app.update(Message::Filter(None));
    app.update(Message::Sort(Sort::Title));
    app.update(Message::Next);
    app.update(Message::Previous);
    app.update(Message::Refresh);
    assert_eq!(
        app.query,
        PageQuery {
            size: 5,
            sort: Sort::Title,
            ..PageQuery::default()
        }
    );
    Ok(())
}
#[test]
fn confirm_is_identity_guarded_cancel_is_read_only_and_last_page_clamps() -> anyhow::Result<()> {
    let dir = tempdir()?;
    let writer = HistoryStore::open(dir.path())?;
    for i in 0..6 {
        writer.mark_checked(&format!("c{i}"), "u")?;
    }
    let (mut app, _) = App::boot(dir.path().into());
    app.update(Message::Size(5));
    app.update(Message::Next);
    let r = app.page.as_ref().unwrap().rows[0].clone();
    app.update(Message::Details(r.id));
    app.update(Message::RequestDelete(r.id));
    app.update(Message::CancelDelete);
    assert_eq!(writer.by_id(r.id)?, Some(r.clone()));
    app.update(Message::RequestDelete(r.id));
    writer.admit(&r.url_id, "u", Admission::Pending)?;
    app.update(Message::ConfirmDelete);
    assert!(app.error.is_some());
    assert_eq!(writer.by_id(r.id)?.unwrap().status, Status::Pending);
    writer.finish(r.id, Outcome::Cancelled)?;
    app.update(Message::Sort(Sort::Title));
    app.update(Message::Next);
    app.update(Message::RequestDelete(
        app.page.as_ref().unwrap().rows[0].id,
    ));
    app.update(Message::ConfirmDelete);
    let p = app.page.as_ref().unwrap();
    assert_eq!((p.index, p.total, p.rows.len()), (0, 5, 5));
    Ok(())
}
#[test]
fn incompatible_profile_is_not_presented_as_empty_and_can_refresh_after_repair()
-> anyhow::Result<()> {
    let dir = tempdir()?;
    let file = dir.path().join(DB_NAME);
    Connection::open(&file)?.execute_batch("CREATE TABLE unrelated(x)")?;
    let mut app = App::open(dir.path().into());
    assert!(app.page.is_none());
    assert!(app.error.is_some());
    std::fs::rename(file, dir.path().join("kept"))?;
    app.update(Message::Refresh);
    assert!(app.error.is_none());
    assert_eq!(app.page.unwrap().total, 0);
    Ok(())
}
