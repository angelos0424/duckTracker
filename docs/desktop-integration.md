# Desktop integration

The iced binary and the paired loopback listener both use `desktop::Adapter::submit`. `Desktop` retains the single `Engine<SqlStore>`, a profile lock and a background tick independent of the visible tab or listener. Synchronous bridge backend calls run on blocking workers. The `Desktop` handle is the boundary for listener configuration, pairing and shutdown; a desktop shell may subscribe to adapter events without owning jobs. At shutdown, retained adapter handles can no longer change the profile.

`HistoryStore` still imports only the archived v1/v2 schema. The scheduler adds its private tables only to the marked Rust profile. It saves the complete engine receipt (including all playlist artifacts), the history row and public attempt/revision together. Only after commit does it publish status. A profile-wide counter, not the SQLite row ID, supplies each new public attempt; deleting a row deletes its receipt, not this counter. Imports have no public attempt history and use the reserved baseline 1. An ordinary duplicate is read-only. Private settings and unknown Electron JSON keys survive saves; only understood fields affect execution. The public wire DTO contains no path, title, process receipt or raw diagnostic.

`GET/POST /downloads` returns tasks with engine receipts, including terminal outcomes for reconnect, not imported history or browser checks. Legacy completed rows deduplicate in place without fabricating a new completion event. Marker synchronization is additive; unmarking must not delete a job. Terminal rows are not loaded into the scheduler at boot. Valid imported pending/queued work can be resumed; historical downloading rows without a Rust receipt are never silently relaunched. See the engine README for the distinct durable crash fences.

## Tests

```sh
cargo test --locked
cargo clippy --all-targets --locked -- -D warnings
(cd crates/download-engine && cargo test --locked)
(cd crates/extension-bridge && cargo test --locked --all-targets)
(cd chrome_extension && npm ci && npm test -- --runInBand && npm run build)
```

`tests/production_adapter.rs` opens the same application services as the window. It pairs via HTTP, subscribes over WebSocket and uses a real supervised child executable in a temporary directory. The executable normally simulates the yt-dlp protocol, with invocation logs and real output bytes. Tests distinguish imported checks from tasks, compare the same mixed watch link from both clients, exercise successful and failed rebind, retry/cancel/restart and stale commands after delete/re-admit. They force SQLite writes to abort after the history/settings write to verify rollback and no false publication. No real media, credentials or user profile is needed.

Optional **installed yt-dlp** check, using synthetic already-present bytes and the real CLI's offline before_dl/after_move path (network and helper subprocesses disabled):

```sh
DUCKTRACKER_YTDLP_PYTHON=/absolute/path/to/venv/bin/python \
  cargo test --locked --test production_adapter paired_start_installed -- --ignored --nocapture
```

This is core integration, not cross-platform release acceptance. Live YouTube downloads, physical desktop/tray/notifications, tool installation, and a Chrome-to-production-app browser run are not demonstrated by the Rust protocol tests. Earlier standalone browser and history performance results are not measurements of this executable.
