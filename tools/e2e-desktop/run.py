#!/usr/bin/env python3
"""Run the real MV3 -> iced test in a fresh loopback-only Linux namespace."""

import argparse
import hashlib
import json
import os
import shutil
import subprocess as sp
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
FIXTURE = HERE.parents[1] / "crates/download-engine/tests/fake_yt_dlp.py"


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    for key in ("binary", "extension", "chrome", "out"):
        ap.add_argument("--" + key, type=Path, required=True)
    ap.add_argument(
        "--binary-sha256", required=True, help="digest from the candidate build receipt"
    )
    ap.add_argument(
        "--completion",
        choices=["recover", "live"],
        default="recover",
        help="complete while MV3 is stopped or while observing the live socket",
    )
    ap.add_argument(
        "--x-root", type=Path, help="optional unpacked Xvfb, xkbcomp and libraries"
    )
    ap.add_argument(
        "--ui-root",
        type=Path,
        help="optional unpacked xdotool, xclip, English tesseract and libraries",
    )
    args = ap.parse_args()
    os.umask(0o077)
    binary, ext, chrome, out = [
        p.resolve() for p in (args.binary, args.extension, args.chrome, args.out)
    ]
    if digest(binary) != args.binary_sha256:
        ap.error("binary digest differs from build receipt")
    manifest = json.loads((ext / "manifest.json").read_text())
    if (
        manifest.get("manifest_version") != 3
        or not (ext / manifest["background"]["service_worker"]).is_file()
    ):
        ap.error("expected built MV3 extension directory")
    if any(f.is_symlink() for f in ext.rglob("*")):
        ap.error("use a standalone built extension directory without symlinks")
    out.mkdir(parents=True, exist_ok=False)
    receipt = {
        "completion": args.completion,
        "binary_sha256": digest(binary),
        "extension_files": {
            str(f.relative_to(ext)): digest(f)
            for f in sorted(ext.rglob("*"))
            if f.is_file()
        },
        "chrome_sha256": digest(chrome),
        "fixture_sha256": digest(FIXTURE),
        "harness_files": {p.name: digest(p) for p in HERE.glob("*.py")},
        "harness_checkout": sp.check_output(
            ["git", "-C", HERE, "rev-parse", "HEAD"], text=True
        ).strip(),
    }
    (out / "inputs.json").write_text(json.dumps(receipt, indent=2) + "\n")
    # Empty root; expose system runtime, selected artifacts and interpreter, not the user's home,
    # session bus, X sockets, personal databases or account. All writable state dies with PID 1.
    cmd = [
        "bwrap",
        "--unshare-all",
        "--die-with-parent",
        "--new-session",
        "--clearenv",
        "--ro-bind",
        "/usr",
        "/usr",
        "--ro-bind",
        "/etc",
        "/etc",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/dev/shm",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/run",
        "--dir",
        "/tmp/home",
        "--dir",
        "/tmp/runtime",
        "--chdir",
        "/tmp/home",
    ]
    for name in ("bin", "sbin", "lib", "lib64"):
        path = Path("/") / name
        if path.is_symlink():
            cmd += ["--symlink", os.readlink(path), str(path)]
        elif path.is_dir():
            cmd += ["--ro-bind", str(path), str(path)]

    def bind(src, dest):
        cmd.extend(["--ro-bind", str(src), str(dest)])

    for prefix in {sys.prefix, sys.base_prefix}:
        if not Path(prefix).is_relative_to("/usr"):
            bind(prefix, prefix)
    bind(binary, "/app/ducktracker")
    bind(chrome.parent, "/chrome")
    bind(ext, "/extension")
    bind(HERE, "/harness")
    bind(FIXTURE, "/inputs/fake_yt_dlp.py")
    # Expose only finished, sanitized observations to the outer writer via stdout.
    path = "/usr/local/bin:/usr/bin:/bin"
    libs = []
    env = {
        "HOME": "/tmp/home",
        "XDG_RUNTIME_DIR": "/tmp/runtime",
        "XDG_SESSION_TYPE": "x11",
        "DISPLAY": ":99",
        "LANG": "C.UTF-8",
        "PYTHONUNBUFFERED": "1",
        "PYTHONDONTWRITEBYTECODE": "1",
        "DUCKTRACKER_YT_DLP": "/tmp/home/fixture/yt-dlp",
        "CHROME": "/chrome/" + chrome.name,
        "BIN_SHA": args.binary_sha256,
        "COMPLETION": args.completion,
        "OMP_THREAD_LIMIT": "1",
    }
    for label, root in [("x", args.x_root), ("ui", args.ui_root)]:
        if root:
            bind(root.resolve(), "/" + label)
            path = f"/{label}/usr/bin:" + path
            libs.append(f"/{label}/usr/lib/x86_64-linux-gnu")
    if args.x_root:
        # Some distro X servers exec /usr/bin/xkbcomp regardless of PATH.
        # Use a private bin view; never install a helper into the host /usr.
        import tempfile

        overlay = tempfile.TemporaryDirectory()
        for p in Path("/usr/bin").iterdir():
            if p.name != "xkbcomp":
                (Path(overlay.name) / p.name).symlink_to("/system-bin/" + p.name)
        (Path(overlay.name) / "xkbcomp").symlink_to("/x/usr/bin/xkbcomp")
        bind("/usr/bin", "/system-bin")
        bind(overlay.name, "/usr/bin")
    if args.ui_root:
        env["TESSDATA_PREFIX"] = "/ui/usr/share/tesseract-ocr/5/tessdata"
    env.update(PATH=path, LD_LIBRARY_PATH=":".join(libs))
    for k, v in env.items():
        cmd += ["--setenv", k, v]
    cmd += ["--", "dbus-run-session", "--", sys.executable, "/harness/scenario.py"]
    if not shutil.which("bwrap"):
        ap.error("bubblewrap/user namespaces required; no host-display fallback")
    with (out / "observations.jsonl").open("x") as log:
        result = sp.run(cmd, check=False, stdout=log, timeout=120)
    print((out / "observations.jsonl").read_text(), end="")
    if result.returncode or not any(
        json.loads(l).get("gate") == "PASS"
        for l in (out / "observations.jsonl").read_text().splitlines()
    ):
        return result.returncode or 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
