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

## Ride HUD

`app/src-tauri/src/hud.rs` opens a second webview on the same bundle at `#hud`. Both
pages poll `get_state`; only the main window handles handlebar buttons and quit questions.
The HUD owns no ride state, and `hud::allows` lists the only commands it may call: a new
command is refused there unless you add it. macOS hosts the webview in a non-activating
`NSPanel`, because a normal window disappears behind another app in native full screen.
Windows and Linux use a borderless always-on-top window.

## Quit and release

- The ride runs in Rust and continues if a window freezes. Closing the main window or
  quitting during a ride asks first. If no page shows the question, the ride stops 5 s
  after the last press, 10 s after the first at the latest. Dock Quit, logout and signals
  cannot ask: they release and exit.
- A controlled ride ends with easy targets and Reset: the trainer's lowest watts and 0 %
  with ERG, 0 % without. Never rely on Reset or a disconnect alone, FTMS does not define
  the resistance they leave. A read-only trainer is never commanded.
- An unconfirmed release at ride end gets one more attempt: a direct reconnect to the same
  peripheral ID, never a scan. Both attempts share 16 s. A command may take 5 s; after the
  first one without an answer the rest get 1 s each. There is no second attempt when less
  than 1 s per command would be left (5 s with ERG, 4 s without).
- While a release is unconfirmed, every release button repeats it on the same trainer with
  the same targets, in at most 29 s. This manual attempt may scan, but accepts only the same
  ID. If the trainer was never found, it searches for the name first asked for again; those
  scans can outlast the 30 s quit limit.
- A manual release reads the trainer's features first. Unreadable features get 50 W and 0 %.
- `TRAINER=fake-drop` loses the link after 20 s, `fake-sim` rejects watts, `fake-asleep` is
  not found by the first manual release, `fake-pad` presses the steer buttons.

## Not yet tested

- The HUD above full-screen video, on several displays and virtual desktops, with real
  clicks on macOS, on Windows, and on Wayland. Screen reader output of the HUD.
- The quit question, sleep prevention and logout during a ride on a Windows PC and a real
  Linux desktop.
- A release retry on a real trainer: after a short link loss at Stop, with the bike asleep,
  and with Bluetooth off. On Windows, reconnecting a trainer or heart rate sensor.
- Real resistance, reconnection and release across the full
  [KICKR BIKE SHIFT checklist](KICKR-TEST.md).
- Other FTMS trainers, and native Windows and Linux hardware compatibility.
- Signed and notarized release installation and upgrades.

Passing the automated checks is not proof of trainer compatibility.
