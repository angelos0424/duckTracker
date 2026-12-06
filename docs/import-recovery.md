# Recovering an Electron import

`ducktracker --import-electron SOURCE --profile NEW_DIR` takes a read-only SQLite snapshot and exits. Open `ducktracker --profile NEW_DIR` to work on the copy. Neither recovery action below needs access to the source or its media.

**Settings.** If a decoded download configuration fails the engine’s validator (for example, a template containing `%(channel)s`, or a relative output folder), the desktop opens Settings in repair mode. The original folder, template and concurrency are shown. Edit the fields or choose **Use supported filename template**. **Review repair… → Save repair** changes only edited fields; Back, opening the profile and closing the window do not save a draft. Unknown JSON keys and unrelated preferences, including separate legacy ports, stay in the private settings document. Quit and reopen the app after saving. Until then there is no scheduler, worker or listener. The repair form is not a reset/recovery mechanism for malformed documents, unknown schemas, corrupt databases or lock/permission failures.

**Interrupted downloads.** A copied `downloading`, `pending` or `queued` row without a Rust receipt is listed under **Interrupted**, not counted as live work, and is never resumed on launch. In **Details → Resolve import…** choose **Keep interrupted** or **Mark cancelled**. Marking cancelled archives the original row and changes its status in one private transaction; it does not signal a process, open/delete a historical path, or start a download. To start again, separately choose **Retry download**. This uses the normal checked URL and scheduler, keeps the row ID and allocates a fresh attempt. The archive remains available in the private database after retry; deleting the history record also deletes its archive, not the media. Checked-only, completed and receipt-owned rows do not offer Resolve. Uncertain Rust worker ownership still follows the normal crash fence.

## Focused checks

```sh
cargo test --locked --test import_recovery
cargo build --release --locked
# Empty, private Xvfb display (1152x800), no WM, private session D-Bus.
# Set up the Python dependencies from tools/e2e-desktop/requirements.txt,
# plus xwininfo, xdotool and English tesseract on PATH.
DUCKTRACKER_DISPOSABLE_X11=1 python tools/e2e-desktop/import_recovery.py /absolute/path/to/ducktracker /new/evidence-dir
```

The native test uses the CLI importer and real window. It checks the review and confirmation paths, process restart, the durable row, fixture child count/output, original source bytes and a historical media sentinel. The Rust tests also cover every imported active status, ownership conflicts, stale writes/commands, transaction failures and preservation of original metadata after retry. All inputs and output files are synthetic.
