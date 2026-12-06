# desktop-shell

Native desktop services for duckTracker #30. The root iced executable now consumes this crate in production; see `../../docs/desktop-integration.md` for its lifecycle and actual-window smoke. The example below is a separate diagnostic harness. This crate alone starts no DB, scheduler, extension server or updater.

## Run it

From `crates/desktop-shell`, on a graphical desktop:

```sh
cargo run --locked --example native -- desktop ./test-profile
# From another terminal: restore the first window, request focus, then exit.
cargo run --locked --example native -- desktop ./test-profile
```

The tray provides **Show / Hide / Restart / Quit**. `H` hides only when a tray is available; `Q` or Escape exits. Closing the window hides when there is a tray, otherwise exits. Losing the Linux tray host restores a hidden window. In the app, apply its saved tray preference before installing (or dropping) the tray; restore a hidden window before disabling it. The example uses X11 or XWayland on Linux: a pure Wayland compositor needs a different window lifecycle/activation consumer. Focus is a request to the window manager, not a promise to override the user's focus policy.

Other explicit commands, after `cargo run --locked --example native --`:

| Command | Effect |
|---|---|
| `notify on completed` / `notify on failed` / `notify off failed` | Submit a fixed, local notification or suppress it before contacting the backend. No path, URL, title or raw stderr. |
| `open-source URL` | Reconstruct a supported YouTube video/playlist URL (HTTPS, no tracking fields). |
| `open-media ROOT FILE` | Open an existing media file under the trusted absolute download root; reject relative/out-of-root paths and nonmedia extensions. Linux passes a read-only non-executable file descriptor to the portal. |
| `pick-folder` | Return a single local folder or cancellation; no settings change. |
| `tools ABS_YTDLP ABS_FFMPEG` | Run only the version commands of explicitly configured, trusted executables, no shell. Distinguishes missing, invalid path, timeout, failure, and installed version. |
| `check-update ABS_YTDLP` | Explicit read-only GET of the official yt-dlp stable release metadata; bounded to 5 seconds and 512 KiB, no redirects or installs. Offline/invalid is not “up to date.” |

Linux: SNI watcher + tray host, session notification daemon, and XDG OpenURI/FileChooser portal as applicable. No GTK/AppIndicator development package required. Windows and macOS use a GUI-thread tray, native notifications and folder dialogs, and OS opening. On Windows use private, local per-user profile/download directories and trusted `.exe` tools. On Windows/macOS a file is dispatched by path; keep the download directory under the user's control. The unpackaged Windows notification demo uses notify-rust’s fallback toast identity; a branded installer should register an app identity. System policy, file associations, desktop permissions and notification settings still apply. `Submitted` is not confirmation that a person saw a popup. On Windows/macOS the native folder dialog returns no selection for cancellation or an unavailable dialog. Version probes cap stdout at 32 KiB and runtime at 3 seconds, discard stderr and reap the direct child. They are not a sandbox for untrusted binaries or wrapper scripts that start descendants.

## Connect to iced

1. **Before DB/engine/bridge startup**, create a running multithread Tokio runtime and `Sink` that enqueues `Event` for the UI (buffer startup events). Call `instance::acquire(profile, sink)`. `Instance::Activated` exits; any error is an error, **not** permission to start a second writer. Keep `Primary` to the end of graceful shutdown. This is an outer UI lease; retain the engine's own store lock. The persistent `.desktop-shell/owner.lock` must not be deleted to unlock it. Each lease publishes a new, private random local-socket/pipe descriptor. No TCP listener, command forwarding or arbitrary arguments. The only accepted IPC request is activation; acknowledgment requires `Activation::handled()` on the consumer side.
2. Install `tray::Tray` from the native GUI thread with a running `tokio::runtime::Handle` **outside a Tokio runtime context**. Keep it on that thread; on Windows/macOS poll its event receivers on a short UI tick. In an iced `Subscription`, wrap queued events as `Message::Native(Event)`. `Show` / `Activate(a)` restore the existing window, unminimize it, and request focus **after** it is visible. Call `a.handled()` after issuing that request, not merely after dequeuing the event. `Hide` / close-to-tray must check `tray::can_hide` at dispatch time; `TrayLost` restores the window. `Restart` and `Quit` are requests, not direct process exits. For #30, route `Restart` to the existing **server restart** handler and `Quit` to the app's confirmation/graceful-shutdown flow. The standalone demo has no server and demonstrates a full shell relaunch instead, after dropping the tray and lease. Do not restart downloads from tray code.
3. Construct `NotificationPolicy::new(saved_setting)` and call `set_enabled` after accepted settings changes. Send `Notice::Completed` or `Notice::Failed` only for a newly committed terminal transition, not a history refresh. Make suppression/delivery failure independent of job state. Use `opening::*` and `tools::*` as asynchronous Settings/Downloads actions (e.g. `iced::Task::perform`); the **app**, not a bridge request, supplies absolute tool paths and the download root. Persist a picked folder only after `Ok(Some(path))`.

## Verification

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo build --locked --example native
# Linux only. Uses its own session bus and a disposable display; never use your personal display.
xvfb-run -a env DUCKTRACKER_DISPOSABLE_X11=1 /usr/bin/python3 tests/linux_smoke.py target/debug/examples/native
```

If `CARGO_TARGET_DIR` is set, substitute that `debug/examples/native`. The opt-in test needs `dbus-run-session`, Python dbus + gi, Xvfb, `xwininfo`, `xprop`, `xev`, `stdbuf` and libXtst. It observes an actual mapped/unmapped X11 window, an `_NET_ACTIVE_WINDOW` request for the same XID following a separate invocation, relaunch/quit, host loss and recovery after primary termination. Synthetic SNI, notification and portal services on a **real private D-Bus** witness registration/menu calls, suppression, canonical URLs, received file descriptors, and picker selection/cancel. No live browser, real media, human-visible popup or OS picker is claimed. Unit tests exercise actual tool processes and loopback HTTP release/error fixtures. Windows target checking is not a Windows desktop run. The root application now has a separate integrated smoke; physical desktop and other-platform QA remain separate gates.
