#![cfg(any(target_os = "linux", target_os = "macos"))]
use ducktracker_download_engine::*;
use std::{
    fs,
    os::unix::fs::PermissionsExt,
    time::{Duration, Instant},
};

#[test]
#[ignore = "opt-in: set DUCKTRACKER_YTDLP_PYTHON to a Python with yt_dlp installed"]
fn installed_ytdlp_offline_structured_protocol() {
    let dir = tempfile::tempdir().unwrap();
    let tool = dir.path().join("offline_protocol.py");
    fs::write(&tool, include_bytes!("offline_protocol.py")).unwrap();
    fs::set_permissions(&tool, fs::Permissions::from_mode(0o700)).unwrap();
    let mut settings = Settings::new(dir.path().join("out"));
    settings.template = "합성 %(title)s [%(id)s].%(ext)s".into();
    let mut e = Engine::open(
        DirectoryStore::open(dir.path().join("state")).unwrap(),
        &tool,
        settings,
        |_| (),
    )
    .unwrap();
    let a = e
        .submit("https://youtu.be/AAAAAAAAAAA", None)
        .unwrap()
        .job
        .attempt;
    let start = Instant::now();
    loop {
        e.tick().unwrap();
        let j = e.job(a.row).unwrap();
        if j.status == Status::Completed {
            assert_eq!(j.title, "한글 제목");
            assert_eq!(j.files.len(), 1);
            assert_eq!(j.files[0].video_id, "AAAAAAAAAAA");
            assert!(
                j.files[0]
                    .path
                    .ends_with("합성 한글 제목 [AAAAAAAAAAA].mp4")
            );
            assert_eq!(
                j.files[0].bytes,
                b"not media: offline protocol fixture".len() as u64
            );
            assert_eq!(
                fs::read(&j.files[0].path).unwrap(),
                b"not media: offline protocol fixture"
            );
            println!(
                "yt-dlp {}: actual before_dl and after_move records verified, {} fixture bytes",
                fs::read_to_string(tool.with_extension("version")).unwrap(),
                j.files[0].bytes
            );
            break;
        }
        assert_ne!(j.status, Status::Failed, "{:?}", j.failure);
        assert!(start.elapsed() < Duration::from_secs(12));
        std::thread::sleep(Duration::from_millis(10));
    }
}
