# Development guide

Velocal Ride is a Tauri desktop app with a Svelte frontend, Rust simulation and
trainer control, and local SQLite storage. Build from the committed lockfiles
using [the development prerequisites](../CONTRIBUTING.md#build-and-test).

- `make check` checks the application, offline tests and dependency inventory.
- `make app-fake` opens the desktop app without a physical trainer. Use a fresh
  profile for tests that import routes or record a ride.
- `make bundle` builds the desktop app. **`make release` is a hardware recovery
  command, not a software publishing command.**

The CLI, crates and application data paths retain the historical
`velocal-trainer` name. See the [roadmap](ROADMAP.md), [privacy notice](../PRIVACY.md)
and [release checklist](RELEASE.md).

## Not yet tested

- Real resistance, reconnection and release across the full
  [KICKR BIKE SHIFT checklist](KICKR-TEST.md).
- Other FTMS trainers, and native Windows and Linux hardware compatibility.
- Signed and notarized release installation and upgrades.

Passing the automated checks is not proof of trainer compatibility.
