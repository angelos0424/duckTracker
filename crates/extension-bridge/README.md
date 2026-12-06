# Paired extension bridge

An opt-in library for the desktop host, not another downloader. Importing it does not start a server. The standalone example uses an in-memory adapter with no DB, child processes or media access. The root iced application uses the SQLite-backed production adapter documented in `../../docs/desktop-integration.md`; the example remains transport-only.

## Desktop integration

1. Implement `Backend` (`src/protocol.rs`) around the **same** job owner and history store used by the desktop. Pass `Arc<dyn Backend>` to `Bridge::bind(addr, trusted_extension_id, backend)`. Configure the ID locally; do not learn it from an incoming request. Use `127.0.0.1:8080`, another selected port, or port zero for tests; display `bridge.addr()` after binding.
2. On a user's local approval, call `approve_pairing()` and privately display the one-time code. In the extension's options enter that code and the displayed endpoint. An unused code expires after two minutes or five submissions. Pairing replaces any previous session. `revoke()` disconnects the paired client, including open event subscriptions. Losing the browser session requires pairing again. Do not log the code, Authorization or WebSocket protocol headers.
3. Implement `start` as an atomic create-or-return-existing operation by `url_id`; return the **current** task, not a synthetic completion. `stop`/`retry` must compare the specified attempt before acting. Maintain monotonic attempt/revision values and publish transitions **after** commit. Only the engine may certify final output and emit `Completed`. Provide a short, public failure reason, not raw tool output. `current` returns a bounded overview, not an authoritative set of IDs. `lookup` returns one public task (or explicit absence) together with the attempt clock read under the same owner lock. Publish removals only after a successful delete. Keep synchronous adapter methods short; never wait for a download while serving one.
4. Implement explicit `mark`/`unmark` without overwriting or deleting a download row. `add_checks` is an additive merge, not replacement. `history_page` returns marked or completed IDs in bytewise ascending order after the exclusive cursor. A pending/failed/cancelled job alone is not a saved badge. Local backup/clear does not propagate deletions.
5. To change the listening port call `bridge.rebind(new_addr).await`. A bind failure returns the OS error and leaves the working endpoint/credential intact. Only persist/display the new setting after success. A successful move retains the backend, invalidates the old transport session, and requires re-pairing. Drop the handle to disable the bridge; job lifetime belongs to the host, not the listener.

## Wire contract

HTTP and WebSocket share the same explicit IPv4 loopback origin. Both require an exact Host and the approved extension Origin. HTTP also requires `X-DuckTracker-Client` equal to that extension origin; no permissive CORS or anonymous compatibility mode. Browser headers are not proof against local processes: private one-use approval and a bearer credential are required. This does not defend against a compromised trusted extension, desktop or browser profile.

| Operation | Request | Response |
|---|---|---|
| Pair | `POST /pair {code}` | session token, kept in trusted `chrome.storage.session` |
| Start | `POST /download {url,urlId}` | typed task receipt, duplicate returns existing attempt |
| Stop / retry | `POST /stop_download` or `/retry {urlId,attempt}` | task receipt or `409` for a stale/conflicting attempt |
| Overview | `GET /downloads` or `POST /downloads {}` | at most 48 receipts: inspect the eight highest row IDs per status, omit non-engine rows. An omitted ID need not be absent. |
| Task state | `POST /task {urlId}` | `{task,throughAttempt}`; `task:null` means no public task for this ID through this clock. This read cannot start or retry work. |
| Mark | `POST /save_history {urlId,marked}` | `{ok:true}` |
| Subscribe | `POST /ticket {}` then WS `/events` | single-use 10-second ticket in offered subprotocol, **not** in the URL; only `ducktracker.v1` is selected |
| Disconnect | `POST /unpair {}` | revoke HTTP, outstanding ticket and active socket |

After WS `ready`, the worker requests one refresh per matching tab. Each mounted toolbar looks up its own ID (also on mount); no terminal or queue roster is downloaded on reconnect. Even an old receipt outside the overview remains addressable. Independently, the worker uploads `{type:"sync-history",data:{data:[...]}}` batches (one `synced` acknowledgement at a time), then requests `{type:"history-page",after:null}` and follows `next` until null. Batches contain at most 128 IDs; duplicate IDs are harmless. Interleaved `download-status` events carry the same `payload` as HTTP receipts. The worker retains at most 64 recent receipts/absence markers to coalesce events. The toolbar reconciles by `(binding,urlId,attempt,revision)`; `download-removed` carries `{urlId,throughAttempt}`. Ignore delayed receipts at or below that clock and ignore removals older than a new attempt. A failed read is not evidence of deletion. No task removal deletes browser badges; missed completions also arrive via the additive ID pages. Only confirmed completion saves a badge automatically. The toolbar can still mark locally without a paired desktop. Task-local `binding` is a non-secret pairing identifier, not a bearer token.

## Reproduce with synthetic data only

From this directory:

```sh
cargo test --locked --all-targets
cargo clippy --locked --all-targets -- -D warnings
(cd ../../chrome_extension && npm ci && npm test -- --runInBand && npm run build)
cargo build --locked --example synthetic
uv run --no-project --with playwright python tests/browser_smoke.py \
  --chrome /path/to/chrome-for-testing --extension ../../chrome_extension/dist \
  --fixture "${CARGO_TARGET_DIR:-target}/debug/examples/synthetic"
```

The browser smoke loads the built MV3 extension in a temporary profile, intercepts a synthetic YouTube page without contacting YouTube, pairs over a random port, checks two-way multi-page sync, and clicks the toolbar. It stops the service worker, changes a task while disconnected, and verifies recovery after wake. It verifies cancellation, retry, stale-attempt rejection, failure, terminal completion, and disconnect. The fixture advances attempts through stdin, never via a test-only network endpoint. For a manual fixture run use `cargo run --locked --example synthetic -- YOUR_EXTENSION_ID 8080`, then `approve` in its private terminal and `quit` when done. Do not use a personal extension profile for this test.

This verifies the **transport component**, not SQLite persistence, real yt-dlp execution, media validation, process reaping, desktop settings/UI, or full acceptance of #30–34.
