# Real Chrome → desktop acceptance (Linux/X11)

Use this gate for the **built candidate**. `browser_smoke.py` uses a synthetic bridge backend; `production_adapter.rs` does not run Chrome. Neither substitutes for this test. Here the browser runs the compiled MV3 extension, and the named desktop executable owns its real window, paired loopback HTTP/WebSocket listener, scheduler and SQLite database. Only the YouTube document and yt-dlp/media bytes are synthetic. This does not exercise live media, a physical desktop, an installed extension update, Windows or macOS.

## Inputs and repeat command

1. Record the product commit, binary build receipt and SHA-256. Use an immutable private copy of that executable; **do not** substitute a shared Cargo target alias from a different build. From the matching extension source (`chrome_extension`), build in a fresh directory using `npm ci --no-audit --no-fund && npm run build`. The extension input is `dist/`, not the source tree. Build/dependency preparation is separate from the fully offline E2E. Use extension-capable **Chrome for Testing** (tested: Linux x86-64 156.0.8078.4; supply its actual `chrome` executable, in the distribution alongside its resources).
2. Linux needs unprivileged Bubblewrap namespaces, Xvfb + xkbcomp, D-Bus, xdpyinfo, xdotool, xclip, Tesseract + English data, system fonts, and the binary/browser runtime libraries. Use Python ≥3.11 in a dedicated venv, with the pinned dependencies in `requirements.txt` (tested with Python 3.14.9, Pillow with XCB support). With system packages installed no extra tool flags are needed. For unpacked Ubuntu x86-64 packages use `--x-root ROOT --ui-root ROOT` pointing to the corresponding package trees containing `usr/bin`, `usr/lib/x86_64-linux-gnu`, and English data in `usr/share/tesseract-ocr/5/tessdata`. The interpreter and venv must be self-contained outside the output directory. Do not use debug/tracing or `python -O`.
3. From the harness checkout, with `PYTHON`, `DESKTOP`, `BUILD_SHA256`, `EXT_DIST`, `CHROME_FOR_TESTING`, `EVIDENCE` set, run both cases. Supply the **independent build-receipt digest**, not a digest taken on faith from a mutable target path. Use a new evidence root for each candidate/attempt:

```bash
set -eu
for mode in live recover; do
  "$PYTHON" tools/e2e-desktop/run.py \
    --binary "$DESKTOP" --binary-sha256 "$BUILD_SHA256" \
    --extension "$EXT_DIST" --chrome "$CHROME_FOR_TESTING" \
    --completion "$mode" --out "$EVIDENCE/$mode"
done
```

The output directories must not exist. Each invocation creates a private network namespace with only loopback, a fresh PID namespace, home, Chrome profile, application profile, private Xvfb and session D-Bus. It exposes selected tools and read-only inputs, not host display sockets or the user's home. The actual executable behind the running desktop PID is hashed. `inputs.json` identifies the harness checkout and actual input file hashes; `observations.jsonl` records sanitized observations. A pass needs subprocess exit 0 and a `PASS` record. No raw WebSocket trace, token, pairing code, desktop screenshot or app DB is exported. On a failed gate keep the attempt; correct its cause and rerun into new directories. No widened timeouts or fabricated status/control events.

## Gate matrix

| Path | Required evidence |
| --- | --- |
| Native Settings → Chrome options | Runtime ID shown by the installed extension; matching committed desktop config; native Approve/Copy, real Pair success at an ephemeral loopback port. |
| Extension mark only | Toolbar save yields a `check` row, not a job or file. Survives download, sync and revocation. |
| Toolbar download → held child | Mixed video/list link launches one canonical video argv. Actual worker-received WS frames include queued and committed downloading progress; UI progress agrees, not saved, DB has no final file. |
| Second admission, native UI | Enter a short link to the same video while the child is held. Read the **rendered** duplicate receipt (ID, state, revision, attempt); same job row, PID, progress and one invocation. A mere unchanged count after a click is insufficient. |
| `live` terminal delivery | Release the child. The real terminal WS frame, toolbar status/badge, completed SQLite row, final path under the configured destination, actual bytes and size agree. |
| `recover` terminal recovery | Stop the real worker, confirm stopped, release the child; check the desktop committed completion while the toolbar still shows downloading. Wake the extension; require worker running and completed state/mark in the toolbar and local history without a second child. |
| Desktop revoke | Worker drops its session after revocation. A new ID's toolbar submission shows the error, adds no row and starts no child. |
| Quit / cleanup | Send a normal window close request (confirm Quit on the shell UI); require exit 0. Reopen SQLite read-only, quick-check and compare persisted row, size and actual file. Remove both profiles, then destroy the namespace including its display/clipboard. |

The downloader fixture source is `crates/download-engine/tests/fake_yt_dlp.py` (already committed). The harness copies it into its private namespace and selects `hold` using a per-ID control file; it never writes product DB rows or publishes a synthetic status. CDP reads status frames and exercises worker lifecycle, not product commands. `native_ui.py` isolates English 1024×720 geometry (1152×800 display) and the core/shell form differences. If a new candidate changes the form, update only the driver after inspecting a **pre-pair** test screen. Keep the same gate assertions. The presence of a layout branch is not evidence of execution against that candidate.
