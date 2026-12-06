mod screen;

use anyhow::{Context, Result, bail};
use ducktracker::history::{HistoryStore, default_profile};
use iced::{Size, window};
use screen::App;
use std::path::PathBuf;

fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut profile = None;
    let mut source = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--help" | "-h") => {
                println!(
                    "ducktracker [--profile DIR]\nducktracker --import-electron SOURCE --profile NEW_DIR\nImport takes a read-only SQLite snapshot, then exits. It never replaces a profile."
                );
                return Ok(());
            }
            Some("--profile") if profile.is_none() => {
                profile = Some(PathBuf::from(
                    args.next().context("--profile needs a directory")?,
                ));
            }
            Some("--import-electron") if source.is_none() => {
                source = Some(PathBuf::from(
                    args.next()
                        .context("--import-electron needs a source database")?,
                ));
            }
            _ => bail!("Unknown or repeated argument {arg:?}; use --help"),
        }
    }
    if let Some(source) = source {
        let dir = profile.context("Import requires an explicit new --profile DIR")?;
        HistoryStore::import_electron(&source, &dir)
            .context("Import failed; no profile replaced")?;
        println!("History imported. Open with --profile {:?}", dir);
        return Ok(());
    }
    let dir = match profile {
        Some(p) => p,
        None => default_profile()?,
    };
    // Keep the outer lease and its IPC runtime alive past the entire iced lifetime.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let (tx, rx) = std::sync::mpsc::channel();
    let sink: desktop_shell::Sink = std::sync::Arc::new(move |e| {
        let _ = tx.send(e);
    });
    let _primary = match rt.block_on(desktop_shell::instance::acquire(&dir, sink.clone()))? {
        desktop_shell::instance::Instance::Primary(primary) => primary,
        desktop_shell::instance::Instance::Activated => return Ok(()),
    };
    let native = std::cell::RefCell::new(Some(screen::Native::new(rx, sink, rt.handle().clone())));
    iced::application(
        move || {
            App::start(
                dir.clone(),
                native.borrow_mut().take().expect("single UI owner"),
            )
        },
        App::dispatch,
        App::view,
    )
    .title("duckTracker")
    .subscription(App::subscription)
    .window(window::Settings {
        exit_on_close_request: false,
        size: Size::new(1024., 720.),
        min_size: Some(Size::new(700., 520.)),
        ..Default::default()
    })
    .run()
    .map_err(|e| anyhow::anyhow!("Opening duckTracker: {e}"))
}
