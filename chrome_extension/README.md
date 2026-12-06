# duckTracker Chrome extension

Build with `npm ci && npm run build`, then load `dist/` as an unpacked MV3 extension in a disposable Chrome profile. Run the extension tests with `npm test -- --runInBand`.

Open **Desktop pairing settings** from the popup. Configure the ID shown there on the desktop, approve pairing on the desktop, and enter its `http://127.0.0.1:PORT` and one-time code. HTTP requests and WebSocket events use that same endpoint. No desktop requests or history sync are made before pairing. **Disconnect** revokes access; if the desktop is unavailable, revoke there as well. Local check marks and text backup/restore remain separate from download success.

See `../crates/extension-bridge/README.md` for the host API, synthetic desktop example, protocol and real-browser smoke test. The older anonymous Electron endpoint is intentionally unsupported.
