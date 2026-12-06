# SQLite history and iced Downloads — historical component handoff

The assembled application now uses the production adapter described in [desktop integration](desktop-integration.md). Results and future-work notes below refer only to the component revision.

Tested source: `869baa8676ad1e3ba2b5535f0814f00f563d9187` on `feat/rust-history-workspace`, based on `3e4bab8c68eb38199e406c2eaaef413df92a59c9`. Electron schema reference: `833b26562d1bb8c8489ad7611e2822783fd518c6`, `electron-app/src/server/DatabaseManager.ts`. This is the history slice, not acceptance of the whole #30 desktop rewrite.

| Requirement | Implemented and exercised |
| --- | --- |
| #35: keep durable identity | Read-only SQLite backup of a synthetic WAL source, including committed rows not yet in the main file. Target opens twice with original `(2, checked)` and `(9, finished)` pairs, NULLs, path, file size, settings JSON and timestamp. Byte comparison of the reopened target detects even a rewrite with equivalent rows. Source `.db`/WAL bytes remain unchanged in this test. |
| #35: versioned conversion | Validate the archived definitions, including the reindexed column order. Apply v2 only to a private v1 snapshot in a transaction; integrity-check and decode imported rows before publishing. Unknown versions/statuses, malformed columns/records, extra triggers, corrupt input or an occupied destination fail without replacement. Normal startup checks the profile marker and schema, without reindexing. |
| #30: history interaction | Bootstrap → profile → SQLite page → iced Downloads. All seven statuses, URL/title, row ID, progress, start, elapsed seconds (if ended), size, optional path/error, filter, sort, page size, previous/next, refresh and confirmed record-only deletion. Active records cannot be deleted here. Empty results and DB errors have different screens. |
| #36: bounded refresh | One read transaction: grouped counts, ordered page of IDs, then details for only those IDs. Stable ID tie-break for every sort. Clamps the last/empty page. The Downloads tab polls `PRAGMA data_version` once a second and reloads only after another connection commits; local deletion refreshes explicitly. Counts include off-page changes. A 10,000-row tied-time fixture was traversed across every status without duplicate/missing IDs. An unreadable off-page detail is counted but not decoded until requested. |

## Storage seam for integration

Use `ducktracker::history::HistoryStore::open(&profile_dir)` on each owning thread; SQLite serializes commits. Give the future job manager and the history screen the **same Rust profile directory**, not the Electron path. Methods return `anyhow::Result<T>`; `false` on conditional writes means no eligible row changed, not that the operation was queued.

- `by_id(i64)` / `by_url_id(&str)` → `Option<Record>`; `page(PageQuery)` → `Page` (rows, global counts, clamped index/page count and revision).
- `mark_checked(url_id, url)` inserts only if absent. `admit(url_id, url, Admission::{Pending,Queued})` inserts or promotes a check in place; it never treats admission as completion.
- `begin_download(id)`, `progress(id, percent, title)`, `finish(id, Outcome::{Completed { file_path, file_size }, Failed(reason), Cancelled})` update eligible rows. `delete_finished(id, url_id)` checks both identifiers and never calls a filesystem operation.
- These are persistence operations, **not** a worker lease or a claim on an attempt. Before wiring retries/restart, have the job manager serialize ownership and reject stale attempts. Still needed: transactional retry/recovery policy, queued-work dispatch, bulk ID-only bridge sync, engine/bridge wiring and their end-to-end tests. Do not use a list of stored history rows as `/downloads` live-process state. Settings are preserved, not edited here.

## Verification

Passed `cargo fmt --check`, `cargo clippy --locked --all-targets -- -D warnings`, `cargo test --locked` (6 storage and 3 screen tests), and `cargo build --release --locked`. In a separate native X11/Xvfb click run, Next showed page 2; returning to page 1, keeping then confirming deletion of record 10000 left exactly 9999 DB rows and the synthetic media sentinel unchanged. The checked-only filter remained selected across a Settings round trip. No personal DB, real media, yt-dlp, extension, server or hosted CI used.

### Release measurement (#36)

Linux x86-64, 6.8.0-149-generic, iced tiny-skia/X11. Same release executable (SHA-256 `099bcb156ef8c3b0bbf80d883780fa68d775294912c7aa5b7c64367da580a6da`), 1024×720 window on a private 1152×800 Xvfb display. Three fresh processes per already-imported profile after one warm-up. Time is process spawn to first sampled display matching the **entire settled reference frame** (includes capture/hash and sampling delay); idle RSS is Linux `VmRSS` of the app alone two seconds later. Fixtures, import, compiler, display server and yt-dlp are excluded. Not SQL-only time, a cold-start guarantee, or a comparison to Electron.

| Synthetic rows | First visible page, ms (runs; median) | Idle RSS, KiB (runs; median) |
| ---: | --- | --- |
| 0 | 56.49, 61.40, 63.80; **61.40** | 17,988, 18,208, 18,116; **18,116** |
| 10,000 | 60.19, 78.56, 62.18; **62.18** | 18,884, 19,000, 19,044; **19,000** |

Reproduce on Linux with Pillow/XCB, `xwininfo` and a dedicated Xvfb display without a window manager:

```sh
cargo build --release --locked
xvfb-run -a -s '-screen 0 1152x800x24 -nolisten tcp' \
  python3 tools/measure_history.py "${CARGO_TARGET_DIR:-target}/release/ducktracker" /path/to/new-results
```

The harness writes each `*-reference.png`, process logs and `results.json`; inspect the two PNGs when repeating to verify that the timed frames show the expected page, not an error. Windows/macOS, real user databases, OS file/URL opening and live downloader/extension integration were not tested by this slice.
