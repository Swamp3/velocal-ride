"""Produce a local review list from installed packages. No provider requests."""
import csv
import json
from pathlib import Path
import subprocess

root = Path(__file__).resolve().parents[1]
host = next(line.split(": ")[1] for line in subprocess.check_output(
    ["rustc", "-vV"], text=True
).splitlines() if line.startswith("host: "))
cargo = json.loads(subprocess.check_output(
    ["cargo", "metadata", "--locked", "--offline", "--format-version", "1",
     "--filter-platform", host], cwd=root
))
rows = set()
for p in cargo["packages"]:
    if p["source"]:
        rows.add(("cargo", p["name"], p["version"], p["license"] or "REVIEW"))
modules = root / "app/node_modules/.pnpm"
for pattern in ("*/node_modules/*/package.json", "*/node_modules/@*/*/package.json"):
    for file in modules.glob(pattern):
        if not file.is_file():
            continue
        p = json.loads(file.read_text())
        rows.add(("npm", p["name"], p["version"], str(p.get("license") or "REVIEW")))
if not any(row[0] == "npm" for row in rows):
    raise SystemExit("Install frontend dependencies first (make frontend)")
out = root / "target" / f"dependencies-{host}.csv"
out.parent.mkdir(exist_ok=True)
with out.open("w", newline="") as stream:
    writer = csv.writer(stream)
    writer.writerow(["ecosystem", "package", "version", "declared license"])
    writer.writerows(sorted(rows))
print(f"{len(rows)} packages in {out.name}. Check missing entries and bundled licenses.")
