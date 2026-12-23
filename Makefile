BIN = ./target/debug/velocal-trainer
W = 80
G = 3
GPX =
KG =

# macOS needs the app bundle for its Bluetooth usage description.
# Windows and Linux can run the release executable without packaging tools.
ifeq ($(OS),Windows_NT)
  DESKTOP := Windows
else
  DESKTOP := $(shell uname -s)
endif
ifeq ($(DESKTOP),Darwin)
  APP := target/release/bundle/macos/Velocal Ride.app
  APP_BIN := $(APP)/Contents/MacOS/velocal-trainer-app
  LAUNCH := open "$(APP)"
else
  APP_BIN := target/release/velocal-trainer-app$(if $(filter Windows,$(DESKTOP)),.exe)
  LAUNCH := "$(APP_BIN)"
endif

.PHONY: help build scan info monitor erg sim release ride capture device-report test check live live-big frontend bundle app app-fake

help:
	@echo "make scan           list trainers"
	@echo "make info           show trainer features"
	@echo "make monitor        live data, read only"
	@echo "make erg W=80       hold watts, Ctrl-C releases"
	@echo "make sim G=3        simulate grade in %, Ctrl-C releases (CW=0.51 sets wind resistance)"
	@echo "make candidate      build local app, source, SBOM and checksums"
	@echo "make release        easy resistance, if left heavy"
	@echo "make ride GPX=route.gpx KG=75   ride a route, Enter pauses, Ctrl-C stops"
	@echo "make capture        log raw trainer data to trainer-recordings/ (local only)"
	@echo "make device-report  write a text file about a trainer that does not work"
	@echo "make bike-report    print the latest real ride summary locally"
	@echo "make run            open the existing desktop app without rebuilding"
	@echo "make run-demo       launch the existing desktop app without Bluetooth"
	@echo "make weekly-inventory  compare locked packages with seven days ago"
	@echo "make icons          regenerate desktop icons from the Velocal mark"
	@echo "make build-app      build the desktop app without opening it"
	@echo "make app            build and open the desktop app"
	@echo "make app-fake       build and run the app without a bike or Bluetooth"
	@echo "make test           run tests"
	@echo "make sbom           generate and check the locked dependency inventory"
	@echo "make check          privacy guard, format check, lint, tests"
	@echo "make live           ask the real Geofabrik and Mapterhorn (about 25 MB), scratch folder target/live"
	@echo "make live-big       also download and import Niedersachsen (512 MB), prints time; wrap in /usr/bin/time -l for memory"

build:
	@cargo build -q

# The binary runs without a shell in between, so make waits for it to release after Ctrl-C.
scan info monitor release: build
	@$(BIN) $@

erg: build
	@$(BIN) erg $(W)

sim: build
	@$(BIN) sim $(G) $(CW)

capture: build
	@$(BIN) capture capture-$(shell date +%Y%m%d-%H%M%S).log

device-report: build
	@$(BIN) report

ride: build
	@$(BIN) ride "$(GPX)" "$(KG)"

test:
	cargo test

.PHONY: check-recordings
check-recordings:
	$(PYTHON) scripts/check-recordings.py

check: check-recordings frontend sbom
	$(PYTHON) -B scripts/test_bike_report.py
	$(PYTHON) scripts/check-release.py
	cargo fmt --all --check
	cargo clippy --workspace --all-targets -- -D warnings
	cargo test --workspace

# Manual, never in `make check`: the real map services, in target/live, not the app's data.
# One thread: the tests ask Mapterhorn one request at a time.
live:
	cargo test -p velocal-trainer-app -- --ignored --test-threads=1 --nocapture live_ --skip live_big

# Release: the app's own speed. Download once, then two imports of that file.
live-big:
	cargo test --release -p velocal-trainer-app -- --ignored --test-threads=1 --nocapture live_big

app/node_modules/.velocal-installed: app/package.json app/pnpm-lock.yaml
	pnpm --dir app install --frozen-lockfile
	@node -e "require('fs').writeFileSync('$@', '')"

frontend: app/node_modules/.velocal-installed
	pnpm --dir app check
	pnpm --dir app test
	pnpm --dir app build

bundle: app/node_modules/.velocal-installed
	pnpm --dir app tauri build

.PHONY: build-app run run-demo existing-app weekly-inventory
ifeq ($(DESKTOP),Darwin)
build-app: bundle
else
build-app: app/node_modules/.velocal-installed
	pnpm --dir app tauri build --no-bundle
endif

app: build-app
	$(LAUNCH)

existing-app:
ifeq ($(DESKTOP),Darwin)
	@test -x "$(APP_BIN)" || { echo "No built app found. Run make build-app first."; exit 1; }
else
	@$(if $(wildcard $(APP_BIN)),,$(error No built app found. Run make build-app first))
endif

run: existing-app
	$(LAUNCH)

run-demo: existing-app
	"$(APP_BIN)" --demo

weekly-inventory: sbom
	$(SBOM_PYTHON) -B scripts/weekly_inventory.py

# Export directly so this also works with Windows cmd.exe.
TRAINER ?= fake
app-fake: export TRAINER := $(if $(filter fake%,$(TRAINER)),$(TRAINER),fake)
app-fake: build-app
	"$(APP_BIN)"

.PHONY: candidate
candidate:
	bash scripts/build-candidate.sh

# The scripts read and print UTF-8, which is not the default on Windows.
export PYTHONUTF8 := 1
# macOS may ship an older python3 alongside a newer Homebrew installation.
# On Windows python3 is usually missing or a Microsoft Store stub.
ifeq ($(DESKTOP),Windows)
SBOM_PYTHON ?= python
else
SBOM_PYTHON ?= $(shell for py in python3 python3.14 python3.13 python3.12 python3.11; do $$py -c 'import tomllib' 2>/dev/null && { echo $$py; break; }; done)
endif
# Enough for the scripts that need no tomllib.
PYTHON = $(or $(SBOM_PYTHON),python3)
.PHONY: sbom
sbom:
	@$(if $(SBOM_PYTHON),,$(error Install Python 3.11+ to generate the SBOM))
	$(SBOM_PYTHON) -B scripts/test_sbom.py
	$(SBOM_PYTHON) -B scripts/sbom.py

.PHONY: bike-report
bike-report:
	@$(PYTHON) scripts/bike-report.py

.PHONY: icons
icons: app/node_modules/.velocal-installed
	node scripts/desktop-icons.mjs
