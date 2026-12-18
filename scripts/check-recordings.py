#!/usr/bin/env python3
"""Reject private trainer recordings in the Git index or a source export."""
from hashlib import sha256
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
# Exact, hand-generated fixtures only. Do not refresh hashes for recordings.
SYNTHETIC = {
    "crates/trainer/testdata/kickr-shift-buttons.log": "81d45733ea36f8ca20b8cae14dc6737e5c9fe700c78398b265c9826c320d1052",
    "crates/trainer/testdata/kickr-shift-ride.log": "30f798c726ec298623dcc68fafe08c9214581bdd46bd827dfaedabfa6bd8328a",
}
RAW_PACKET = (
    r"^[[:space:]]*[0-9]+([.][0-9]+)?[[:blank:]]+"
    r"[0-9a-f]{8}(-[0-9a-f]{4}){3}-[0-9a-f]{12}"
    r"[[:blank:]]+([0-9a-f]{2})+[[:space:]]*$"
)
RAW_EXPORT = re.compile(
    RAW_PACKET.replace("[[:blank:]]", r"[ \t]").replace("[[:space:]]", r"[ \t\r]"),
    re.IGNORECASE | re.MULTILINE,
)
SKIP_BUILD = {".git", "node_modules", "target", "dist", "__pycache__"}


def git(*args):
    return subprocess.run(["git", "-C", str(ROOT), *args], stdout=subprocess.PIPE, check=False)


def checked(result, allowed=(0,)):
    if result.returncode not in allowed:
        result.check_returncode()
    return result.stdout


def paths_from(data):
    return {os.fsdecode(p) for p in data.split(b"\0") if p}


def blocked_path(path):
    parts = PurePosixPath(path.lower()).parts
    return (
        "trainer-recordings" in parts
        or parts[-1].startswith("capture-")
        or parts[-1].endswith(".log")
    )


def inspect_index():
    paths = paths_from(checked(git("ls-files", "--cached", "-z")))
    flagged = paths_from(
        checked(git("grep", "--cached", "-I", "-i", "-l", "-z", "-E", RAW_PACKET, "--", "."), (0, 1))
    )
    flagged.update(path for path in paths if blocked_path(path))
    for path in paths & SYNTHETIC.keys():
        if sha256(checked(git("show", ":" + path))).hexdigest() == SYNTHETIC[path]:
            flagged.discard(path)
        else:
            flagged.add(path)
    return flagged


def inspect_export():
    flagged = set()
    for folder, dirs, names in os.walk(ROOT):
        dirs[:] = [name for name in dirs if name not in SKIP_BUILD]
        for name in names:
            path = Path(folder) / name
            relative = path.relative_to(ROOT).as_posix()
            if relative in SYNTHETIC:
                if path.is_symlink() or sha256(path.read_bytes()).hexdigest() != SYNTHETIC[relative]:
                    flagged.add(relative)
            elif blocked_path(relative):
                flagged.add(relative)
            elif not path.is_symlink():
                data = path.read_bytes()
                if b"\0" not in data and RAW_EXPORT.search(data.decode("utf-8", errors="replace")):
                    flagged.add(relative)
    return flagged


def main():
    if (ROOT / ".git").exists():
        flagged = inspect_index()
    else:
        flagged = inspect_export()
    if flagged:
        print("Private recording guard rejected these files (no contents shown):", file=sys.stderr)
        for path in sorted(flagged):
            print(f"  {path!r}", file=sys.stderr)
        return 1
    print("Private recording guard passed.")
    return 0


if __name__ == "__main__":
    sys.exit(main())
