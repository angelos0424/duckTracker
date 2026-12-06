# Desktop integration

The iced binary and the paired loopback listener both use `desktop::Adapter::submit`. `Desktop` retains the single `Engine<SqlStore>`, a profile lock and a background tick independent of the visible tab or listener. Synchronous bridge backend calls run on blocking workers. The `Desktop` handle is the boundary for listener configuration, pairing and shutdown; a desktop shell may subscribe to adapter events without owning jobs. At shutdown, retained adapter handles can no longer change the profile.

`HistoryStore` still imports only the archived v1/v2 schema. The scheduler adds its private tables only to the marked Rust profile. It saves the complete engine receipt (including all playlist artifacts), the history row and public attempt/revision together. Only after commit does it publish status. A profile-wide counter, not the SQLite row ID, supplies each new public attempt; deleting a row deletes its receipt, not this counter. Untouched terminal imports have no public attempt history and use the reserved baseline 1. Explicitly resolving an interrupted import allocates a fresh public attempt in the private copy, without creating a worker. A delete confirmation is tied to the row, status and displayed attempt: it cannot delete a newer retry even if that retry has already finished. An ordinary duplicate is read-only. Private settings and unknown Electron JSON keys survive saves; only understood fields affect execution. The public wire DTO contains no path, title, process receipt or raw diagnostic.

`GET/POST /downloads` provides a bounded overview (up to 48 receipts), not the complete job history. Reconnecting toolbars use `POST /task {urlId}` for each mounted ID; only this lookup can report absence for that ID through a specific attempt. Legacy completed rows deduplicate in place without fabricating a new completion event. Marker synchronization is additive; unmarking must not delete a job. Terminal rows are not loaded into the scheduler at boot. Imported pending, queued and downloading rows without Rust receipts are interrupted history, not work to resume. See [import recovery](import-recovery.md) for explicit resolution and private settings repair, and the [engine recovery rules](../crates/download-engine/README.md#output-and-recovery-contracts) for handling uncertain worker ownership.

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

## Running the integrated desktop

`cargo build --release --locked` builds the actual `ducktracker` window. Use `--profile` with a fresh private directory; import remains a separate read-only snapshot command. The activation-only shell lease precedes GUI, DB and engine startup. An unavailable or busy lease never falls through to another engine. Closing or minimizing can hide the existing window only with an active tray; losing the tray host restores it. With no tray, closing asks before shutting down. A confirmed quit fences the bridge, stops and joins the scheduler and tears down its children before the application releases its primary lease. Restart server is not quit: it replaces the HTTP/WS service on the reserved socket, invalidates its session and does not replace the scheduler. The tray and window show the effective address, not an uncommitted port field.

Settings edits and folder selections are drafts. Confirm **Save settings** or **Restore defaults** to persist. `language`, `minimizeToTray` and `showNotifications` use the original JSON keys; a failed bind or SQLite write does not change runtime preferences. The Settings form previews English/Korean; this does not translate the entire history screen or OS menus. Versions are local probes; only **Check yt-dlp update** requests release metadata, and failure is shown as unknown. There is no installer. Fixed-text notifications come from committed engine transitions, never from refreshing or replaying history. The open actions validate canonical YouTube identity or app-published media under the configured folder, and use the portal on Linux. Imported arbitrary paths are not opened.

### Private production browser-test bootstrap

1. Launch the real binary on a disposable display and session bus with a fresh `--profile` and a private trusted fixture executable in `DUCKTRACKER_YT_DLP`. Load the built extension in a disposable browser profile, obtain its actual unpacked extension ID, and choose a free loopback port. Do not use a production profile, port, credential or external video.
2. Open **Settings**, enter that ID and port, then **Save settings → Apply**. Verify the header shows the expected port; **Pair extension → Copy code** sends the ephemeral value to the private clipboard. Supply the same endpoint and code to the extension options. Do not log, screenshot or store the code, bearer or WS ticket. No unauthenticated bootstrap route exists. `tools/desktop_smoke.py` drives these same controls with a protocol client; it does not launch Chrome.
3. Switch to **Downloads → Add download…** before using Paste or direct entry. Auto-prefill reads a valid clipboard URL into a draft; Queue is the admission action. Compare the desktop and authenticated extension receipt by content ID/attempt and count actual fixture child runs and output bytes. After a successful endpoint change or restart, pair again at the displayed address.

### Linux integration exercise

On an **empty disposable 1152×800 Xvfb display** with XTest, inside a private `dbus-run-session`, run `DUCKTRACKER_DISPOSABLE_X11=1 python3 tools/desktop_smoke.py /absolute/path/to/ducktracker /new/evidence-directory`. The test needs Pillow/XCB and tkinter, system Python with D-Bus/GLib, xprop, xev, xwininfo and stdbuf. It drives actual iced controls, bounded child processes and the real loopback service, with synthetic portal/notification/tray hosts. All test profiles, media and credentials are disposable. Captures are local test evidence; do not publish profile paths or pairing frames.

This is a local Linux X11 candidate, not a signed cross-platform release. A focus request does not guarantee a window manager will grant focus. Pure Wayland/winit lacks hide/focus primitives: the app avoids close-to-tray there and does not acknowledge unsupported activation. Physical tray hosts, user-visible notifications, Windows/macOS GUI behavior and live YouTube downloads require separate verification. Earlier standalone browser/performance measurements do not establish results for this binary.
