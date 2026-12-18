#!/usr/bin/env bash
# Keep developer paths out of Rust panic messages and bundled source locations.
set -euo pipefail
if [[ -n $(git status --porcelain) ]]; then
  echo "Commit changes first so the app matches the source archive." >&2
  exit 1
fi
export VELOCAL_REVISION=$(git rev-parse HEAD)
python3 scripts/check-release.py
export RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build"
make sbom
make bundle
bash scripts/package-macos.sh
