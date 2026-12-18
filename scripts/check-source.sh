#!/usr/bin/env bash
# Test the files a rider receives, away from the checkout and its installed modules.
set -euo pipefail
if [[ $# != 2 || ! -f "$1" || ! -f "$2" ]]; then
  echo "Usage: bash scripts/check-source.sh SOURCE.tar.gz INVENTORY.cdx.json" >&2
  exit 2
fi
work=$(mktemp -d "${TMPDIR:-/tmp}/velocal-source.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
tar -xzf "$1" --strip-components=1 -C "$work"
(
  cd "$work"
  make check
  python3 scripts/dependency-inventory.py
)
python3 - "$2" "$work/target/velocal.cdx.json" <<'PYTHON'
import json
from pathlib import Path
import sys

def inventory(path):
    data = json.loads(Path(path).read_text())
    # Each pnpm invocation creates a new document ID and creation time.
    data.pop("serialNumber", None)
    data["metadata"].pop("timestamp", None)
    return data

if inventory(sys.argv[1]) != inventory(sys.argv[2]):
    raise SystemExit("Source inventory differs from the packaged CycloneDX document")
PYTHON
mkdir -p target/source-review
cp "$work"/target/dependencies-*.csv target/source-review/
echo "Source checks passed and CycloneDX matches the packaged inventory."
