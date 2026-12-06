//! A native test executable doubles as the fake downloader, postprocessor and
//! abrupt-exit host. Cargo builds it, so no cmd.exe, Python, compiler at test
//! runtime, installed yt-dlp or extra packaging is required.
#[cfg(windows)]
#[path = "support/windows_cases.rs"]
mod cases;
#[cfg(windows)]
#[path = "support/windows_tool.rs"]
mod tool;

fn main() {
    #[cfg(not(windows))]
    println!("Windows worker suite skipped: requires native Windows");
    #[cfg(windows)]
    match std::env::args().nth(1).as_deref() {
        Some("--ignore-config") => tool::worker(),
        Some("--helper") => tool::helper(),
        Some("--owner") => cases::crash_owner(),
        None | Some("--nocapture") => cases::suite(),
        other => panic!("unexpected Windows fixture invocation: {other:?}"),
    }
}
