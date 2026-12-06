use std::{env, fs, path::Path, process, thread, time::Duration};

pub(super) const NAME: &str = "한글 & spaces [AAAAAAAAAAA].mp4";
pub(super) const TEMPLATE: &str = "한글 & spaces [%(id)s].%(ext)s";
pub(super) const BYTES: &[u8] = b"offline native fixture";

fn ready(path: &Path) {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, process::id().to_string()).unwrap();
    fs::rename(tmp, path).unwrap();
}
pub(super) fn helper() {
    ready(Path::new(&env::args_os().nth(2).unwrap()));
    thread::sleep(Duration::from_secs(45));
}
pub(super) fn worker() {
    let args: Vec<_> = env::args().skip(1).collect();
    assert_eq!(args[args.len() - 2], "--");
    let id = args
        .last()
        .unwrap()
        .strip_prefix("https://www.youtube.com/watch?v=")
        .unwrap();
    let option = |key| &args[args.iter().position(|v| v == key).unwrap() + 1];
    assert_eq!(option("-o"), TEMPLATE);
    assert_eq!(option("-P"), ".");
    assert!(args.iter().any(|x| x == "--no-playlist"));
    let stage = env::current_dir().unwrap();
    let root = stage.parent().unwrap();
    let mode = fs::read_to_string(root.join(format!("{id}.mode"))).unwrap_or_default();
    if mode == "nonzero" {
        process::exit(23)
    }
    if mode == "no-final" {
        println!("[download] 100%");
        return;
    }
    if mode == "noisy" {
        for _ in 0..8 {
            let noise = "x".repeat(20000);
            println!("{noise}");
            eprintln!("{noise}");
        }
    }
    println!("DT_TITLE\t\"테스트 제목\"");
    eprintln!("DT_PROGRESS\t 47.5%");
    if mode == "tree" {
        let child = process::Command::new(env::current_exe().unwrap())
            .arg("--helper")
            .arg(root.join("helper.pid"))
            .spawn()
            .unwrap();
        // Intentionally leave a postprocessor (and inherited stdio) behind the leader.
        drop(child);
        ready(&root.join("leader.pid"));
        for _ in 0..4500 {
            if root.join("release").exists() {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        assert!(
            root.join("release").exists(),
            "timed out waiting for driver"
        );
    }
    let name = NAME.replace("AAAAAAAAAAA", id);
    let path = stage.join(&name);
    fs::write(&path, BYTES).unwrap();
    let reported = match mode.as_str() {
        "missing" => stage.join("absent.mp4"),
        "outside" => root.join(&name),
        "alternate-stream" => stage.join("other.mp4:stream.mp4"),
        "traversal" => std::path::PathBuf::from(r"child\..\fake.mp4"),
        _ => path,
    };
    // Typical yt-dlp output is a DOS path, not Rust canonicalize's verbatim form.
    let text = reported.to_str().unwrap();
    let text = text.strip_prefix(r"\\?\").unwrap_or(text);
    print!(
        "DT_FINAL\t\"{id}\"\t{}",
        serde_json::to_string(text).unwrap()
    ); // EOF without newline
}
