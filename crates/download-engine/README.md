# duckTracker download engine

Standalone Rust path dependency for the engine portion of #30–34. It opens no ports, starts no service, and knows nothing about iced, Chrome or the Electron database. Production downloads use the configured **absolute** yt-dlp executable (no shell). The app owns that executable, its trusted environment/helper search path and all settings. Requests can supply only a YouTube content URL and an optional matching content ID.

## One owner for both clients

```rust,no_run
use ducktracker_download_engine::{DirectoryStore, Engine, Error, Event, Settings};
use std::path::Path;

fn worker(state: &Path, destination: &Path, yt_dlp: &Path) -> Result<(), Error> {
    let store = DirectoryStore::open(state)?; // dedicated private directory
    let mut engine = Engine::open(store, yt_dlp, Settings::new(destination.into()), |event| {
        match event {
            Event::Changed(job) => { /* send this job to the UI; notify only on terminal changes */ }
            Event::Progress { attempt, percent, title } => { /* update this attempt only */ }
        }
    })?;
    let receipt = engine.submit("https://youtu.be/AAAAAAAAAAA", Some("AAAAAAAAAAA"))?;
    // Both UI and authenticated bridge send requests to this same worker. A repeated
    // submit returns the current row/attempt/status, without mutation or notification.
    engine.tick()?; // call periodically, e.g. every 25–50 ms, including while a listener restarts
    let state = engine.job(receipt.job.attempt.row);
    engine.shutdown()?; // on application exit, not on listener replacement
    Ok(())
}
```

- `submit` durably accepts into `Queued`; it **does not** mean the file is complete. `tick` starts the lowest waiting row IDs up to the current capacity (1–10). Admission is capped at 256 waiting jobs. `retry(Attempt)` explicitly reuses a failed/cancelled row with a new generation and clears the former outcome. `cancel(Attempt)` removes queued work or stops the running process group. Stale tokens do not release slots. Retain the engine across port/listener replacement.
- `apply_settings(Settings)` validates and persists before changing active settings. `settings()` is the effective configuration. Format, destination and template are captured at **dispatch**, including for already-queued rows. Lowering concurrency does not interrupt current jobs. Valid templates are flat filenames ending in `.%(ext)s`, with the documented allowlist in `Settings::validate`. `Quality` supports Best, P1080, P720 and P480. Port rebinding/rollback, settings UI and notification policy belong to the embedding application, not this crate.
- `Store` is an exclusive lifetime lease with durable `load/save`, `load_settings/save_settings` and optional row allocation (`allocate_row`). The included `DirectoryStore` stores individual JSON records using atomic replacement and file/directory sync. Use it only in a dedicated owner-private directory on a local filesystem. A failed persistence operation is not a successful update; stop using the faulted owner, call `shutdown`, drop it, and inspect/reopen. The callbacks run synchronously after persistence; keep them nonblocking and non-panicking. There is no exactly-once remote event delivery contract: reconnect by reading snapshots.
- A SQLite adapter should own the **same** single scheduler, keep stable history row IDs keyed by `source.id()` (legacy `url_id`), store the full attempt/ownership receipt, and commit history projection and receipt together. Load existing completed/failed/cancelled records; do not make browser-only `check` entries jobs. Preserve them until an explicit download request. Do not report `Launching`, `Cancelling` or `Finalizing` as terminal; a legacy projection can map them to `pending`, `downloading`, `downloading` respectively. `DirectoryStore` retains terminal rows in `jobs()`; the app’s indexed SQLite store retrieves terminal receipts on demand. In either case `jobs()` is not the public extension API or a paginated history query. Purpose-build and authorize the network projection rather than serializing the private `Job` wholesale.

## Output and recovery contracts

Normal/watch, short links, Shorts and embeds canonicalize to one video ID; watch links with a list still mean one video. A playlist-only URL is one job with a verified `Artifact { video_id, path, bytes }` per reported member (limit 500). It is **not** expanded into independent history jobs or deduplicated against separately requested members. Raw URL parameters, arbitrary downloader flags, human log lines and guessed merge paths are not recorded.

The engine runs yt-dlp in a unique private stage under the selected output folder. A successful exit, structured `after_move` record and a readable nonempty regular file in that stage are required. Each verified file is published under its actual basename via a same-filesystem, no-overwrite hard link. Existing files/symlinks or unsupported filesystems cause a visible failure, never an overwrite. A 100% progress event is not a completion. A playlist is not a filesystem transaction: a late I/O failure may leave already-published files, but no successful job. The engine does not delete previously published files. It assumes an app-controlled destination and trusted downloader, not a sandbox against a hostile local OS/user.

On normal shutdown the owner signals each process group (including non-detached postprocessors), waits for the direct child and persists a new queued attempt. User cancellation persists its intent **before** signalling; cancelled work never auto-resumes. On reopen:

| Durable row | Action |
|---|---|
| Pending / Queued | Queue once, dispatch on tick |
| Downloading / Cancelling, recorded group demonstrably absent | Fresh queued generation / terminal Cancelled |
| Launching without a receipt, or live/unknown group | Refuse to open (`UnresolvedOwner`); no process is signalled from disk |
| Finalizing | Failed (`InterruptedPublish`); inspect files before explicit retry |
| Completed / Failed / Cancelled | Preserve; no automatic execution |

A hard parent kill may leave its child running or a hidden stage behind. Recovery fences work while ownership is live/uncertain; it does not kill arbitrary saved PIDs, automatically clean orphan stages, promise byte-resume, or guarantee a single lifetime invocation after a crash. Deliberately detached helpers are outside process-group supervision. The host must not steal the engine's child waits or ignore SIGCHLD. Linux exercised; macOS uses the Unix group backend but was not exercised. Other platforms explicitly refuse execution pending a native process-tree backend.

## Local checks

From this directory (no root workspace changes required):

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
# Optional installed yt-dlp protocol check: real CLI implementation, synthetic
# already-present bytes; forbids network and subprocess helpers. No YouTube access.
DUCKTRACKER_YTDLP_PYTHON=/absolute/path/to/venv/bin/python \
  cargo test --locked --test offline_protocol -- --ignored --nocapture
```

The normal suite uses Python 3 executable fixtures and temporary stores/output. It covers actual process launches, simultaneous capacity, capped queue, matching app/bridge-style requests, option snapshots, stale completion, missing/inaccessible finals, nonzero exit, unchanged preexisting files, Unicode filenames, multi-member verification, next-job progress, group cancellation, shutdown/reopen, and Linux process death with a surviving child. The ignored crash-helper entry point is invoked by the ordinary Linux crash test. No test requires a user DB, media download, live server, or installed desktop app.
