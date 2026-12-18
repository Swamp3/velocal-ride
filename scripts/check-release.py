"""Validate release metadata without creating a tag or accessing GitHub."""
import argparse
import datetime
import json
import pathlib
import re
import subprocess

root = pathlib.Path(__file__).resolve().parents[1]
parser = argparse.ArgumentParser()
parser.add_argument("--release", action="store_true", help="require a dated changelog entry and license")
parser.add_argument("--tag", help="require this exact v-prefixed application version")
parser.add_argument("--print-version", action="store_true", help="emit only the validated application version")
options = parser.parse_args()
version = json.loads((root / "app/src-tauri/tauri.conf.json").read_text(encoding="utf-8"))["version"]
if not re.fullmatch(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?", version):
    raise SystemExit("Version must be numeric major.minor.patch with an optional prerelease suffix")
if options.tag is not None and options.tag != "v" + version:
    raise SystemExit(f"Tag must match the app version: expected v{version}")
if json.loads((root / "app/package.json").read_text(encoding="utf-8"))["version"] != version:
    raise SystemExit("Frontend and Tauri versions must match")
license_text = (root / "LICENSE").read_text(encoding="utf-8")
if not all(s in license_text for s in (
    "Commons Clause", "License Condition v1.0", "Software: Velocal Ride",
    "Apache License, Version 2.0", "END OF TERMS AND CONDITIONS",
)):
    raise SystemExit("Expected the combined Apache 2.0 and Commons Clause project license")
workspace = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--no-deps", "--format-version", "1"], cwd=root
))
manifest = next(p for p in workspace["packages"] if p["name"] == "velocal-trainer-app")
locked = (root / "Cargo.lock").read_text(encoding="utf-8")
if manifest["version"] != version or f'name = "velocal-trainer-app"\nversion = "{version}"' not in locked:
    raise SystemExit("Tauri, Cargo manifest and Cargo.lock versions must match")
notes = (root / "CHANGELOG.md").read_text(encoding="utf-8")
headers = re.findall(r"^## (.+)$", notes, re.M)
if not headers or headers[0] != "[Unreleased]":
    raise SystemExit("Start the changelog with ## [Unreleased]")
seen = set()
for heading in headers[1:]:
    match = re.fullmatch(r"\[(\d+\.\d+\.\d+(?:-[\w.-]+)?)\] - (\d{4}-\d{2}-\d{2})", heading)
    if not match or match[1] in seen:
        raise SystemExit(f"Invalid or duplicate release heading: {heading}")
    datetime.date.fromisoformat(match[2])
    seen.add(match[1])
if options.release:
    blockers = []
    if len(headers) < 2 or not headers[1].startswith(f"[{version}] - "):
        blockers.append(f"No current dated entry for {version}")
    if blockers:
        raise SystemExit("\n".join(blockers))
print(version if options.print_version else f"Desktop metadata consistent ({version})")
