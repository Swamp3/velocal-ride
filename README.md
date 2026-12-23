<p align="center">
  <img src="app/src-tauri/icons/128x128@2x.png" width="100" height="100" alt="">
</p>
<h1 align="center">Velocal Ride</h1>
<p align="center">
  Ride a GPX route, explore local roads or follow a structured workout on your indoor trainer.<br>
  Your rides stay on your computer. No account required.
</p>
<p align="center">
  <a href="#run-from-source">Build from source</a> ·
  <a href="#connect-your-trainer">Connect a trainer</a> ·
  <a href="#compatibility">Compatibility</a> ·
  <a href="CHANGELOG.md">Changelog</a>
</p>

![Live ride in Berlin with a map, power, heart rate, cadence and workout intervals](docs/screenshots/ride.png)

**Ride with the map in view.** Follow the road grade or hold a power target in ERG mode.
The interval timeline shows how much effort is left and what comes next.

| Choose a ride | Review your effort |
| --- | --- |
| [![Routes, elevation profiles and workout previews](docs/screenshots/routes.png)](docs/screenshots/routes.png) | [![Post-ride charts for power, heart rate, cadence, speed and elevation](docs/screenshots/analysis.png)](docs/screenshots/analysis.png) |
| Pick a starting road, repeat a circuit or pair a route with a workout. | Move through the ride second by second to compare power, cadence and heart rate with the terrain. |

Screenshots use simulated ride data. Map by [OpenFreeMap](https://openfreemap.org/)
© [OpenMapTiles](https://openmaptiles.org/), data from [OpenStreetMap contributors](https://www.openstreetmap.org/copyright).

**Desktop source preview.** No public binary download is available.
Velocal Ride is source-available under the [Apache License 2.0 with Commons Clause 1.0](LICENSE).
Read the [licensing guide](docs/LICENSING.md) before redistributing a build.

## Run the packaged app

The Apple Silicon candidate includes an app ZIP, matching source tarball,
CycloneDX inventory, build record and SHA256SUMS. Keep the files together.
Open Terminal in that folder and run `shasum -a 256 -c SHA256SUMS`. Stop if any
check fails. The checksum detects file changes, but cannot verify the publisher.

Extract the ZIP and move **Velocal Ride.app** to Applications. This private
build has no Developer ID signature or notarization. If macOS blocks launch,
use the source instructions below. To try the app without Bluetooth, quit any
running copy first and run the following command.

```sh
"/Applications/Velocal Ride.app/Contents/MacOS/velocal-trainer-app" --demo
```

## Run from source

You do not need build tools to open a prebuilt app. These steps are for
people who want to compile Velocal Ride from a source checkout.

Install Git, Rust 1.93 via rustup, Node.js 24, and pnpm 12.28.0
(`npm install --global pnpm@12.28.0`). Install GNU Make only if you use the
`make` commands below. Use a native desktop terminal and the
[Tauri prerequisites](https://v2.tauri.app/start/prerequisites/) for your OS.

| Desktop | Additional setup |
| --- | --- |
| macOS | Install Xcode Command Line Tools with `xcode-select --install`. Allow Bluetooth when prompted. |
| Windows x64 | Use the MSVC Rust toolchain, Visual Studio Build Tools with **Desktop development with C++**, Windows SDK, CMake and Edge WebView2 Runtime. Build in Windows, outside WSL. |
| Linux | Use a graphical session with WebKitGTK 4.1 and D-Bus development files. Enable BlueZ for Bluetooth. Zenity handles local road file selection. |

On Ubuntu 24.04, install the native dependencies with

```sh
sudo apt install build-essential pkg-config cmake libwebkit2gtk-4.1-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev libxdo-dev bluez zenity xdg-utils
```

**Windows without Make:** From PowerShell in the repository root, run
`.\scripts\start-windows.cmd --build` to build and open the full app. After
that, double-click `scripts/start-windows.cmd` or run it without `--build` to
open the existing executable. It never builds unless you pass `--build`.

**macOS, Linux, or Windows with Make:** From the repository root, run
`make app` to build and open the full app, or `make run` to open an existing
build without recompiling. The first build downloads dependencies. Keep the
terminal open until the app exits on Windows and Linux.

The full app also has an optional simulation mode: `make app-fake` builds and
runs it without Bluetooth, and `make run-demo` uses the existing build.
Simulated rides use a separate database. See the [desktop test plan](docs/DESKTOP-TEST.md).

| Command | Result |
| --- | --- |
| `make build-app` | Compile without opening the app |
| `make app` / `make app-fake` | Build and open in real / simulated mode |
| `make run` / `make run-demo` | Open the last build in real / simulated mode without rebuilding |

Quit the current copy before switching modes. After changing branches, rebuild
to test the new checkout. See [build details](CONTRIBUTING.md#build-and-test).

## Connect your trainer

1. Open **Devices**, scan, choose your Bluetooth FTMS trainer and optionally
   a heart rate sensor. **Check compatibility** reads advertised features and
   disconnects without changing resistance.
2. Enter weight, bike settings and FTP in **Profile**. Use **Controls** to
   configure supported KICKR BIKE shifter buttons. Find pages with ⌘ K or Ctrl K.
3. Import a GPX track with elevation under **Routes**. For **Free ride**, first
   add a road region in **Maps**, then choose a start, destination or loop distance.
4. Choose grade simulation or a workout. Starting a real ride can change pedal
   resistance. **Stop** ends the ride and requests an easy setting before release.
   Use **Release resistance** if the pedals remain heavy. **HUD** opens a small
   window with live numbers above other apps; hiding it keeps the ride going.
5. Open **Bike report** after stopping or in **History** to review gear changes,
   30-second averages and release status. For the [flat-road test](docs/KICKR-TEST.md),
   `make bike-report` prints the latest real ride's report without opening the app.

Map display and terrain downloads use online providers. See [Privacy](PRIVACY.md)
before configuring calendar sync, satellite imagery or sharing ride exports.

## Compatibility

| Target | Current status |
| --- | --- |
| macOS / Apple Silicon | Local builds and simulated rides, including the HUD. Real-bike checks pending for this revision. |
| Linux | Simulated rides in a virtual Ubuntu 24.04 desktop. Real desktop sessions and hardware behavior unverified. |
| Windows | Source build target prepared. Native launch and hardware behavior unverified. |
| Android and iOS | Outside the desktop release. |

The KICKR BIKE SHIFT is the local test bike. Other FTMS trainers are unverified.
Grade simulation plus ERG supports automatic watt targets. Grade-only trainers
show manual workout targets. Without compatible simulation control, the app
can record read-only rides if the required telemetry subscriptions work.
Wahoo buttons and gears are optional.

## Troubleshooting

Open **Devices → Diagnostics** or **Profile → Diagnostics**. Refresh after
reproducing a problem. Look for connection, pause, recovery and release events.
Copy only after reviewing the timestamps. Clear log removes events without
deleting ride history. See [private reporting](SECURITY.md) for sensitive issues.

If your trainer sends no data, shows wrong values or ignores the app, write a device report:

- **Windows ZIP:** extract the whole ZIP, then double-click `device-report.cmd`.
- **Linux ZIP:** extract it and run `./velocal-trainer report` in a terminal there.
- **From source:** run `make device-report`.

Follow the text on screen. You get one text file with the model, services and raw values
of the trainer you pick. An optional control test changes the resistance slightly, only
after you type `yes`. Read the file, then attach it to a
[bug report](.github/ISSUE_TEMPLATE/bug.md). The report has not been tested on real
hardware yet.

## Support Velocal Ride

If you enjoy the app, you can [buy me a coffee](https://buymeacoffee.com/timoa).
Testing a ride, reporting a bug or improving the documentation also helps.
All features are available without a donation.

## Development

- [Build and contribute](CONTRIBUTING.md) · [Changelog](CHANGELOG.md) · [Private reporting](SECURITY.md)
- [Development guide](docs/DEVELOPMENT.md) · [Roadmap](docs/ROADMAP.md) · [Release checklist](docs/RELEASE.md)
- [Third-party review](THIRD_PARTY_NOTICES.md) · [Licensing guide](docs/LICENSING.md)

Run `make check` for offline tests and build checks. Use `make bundle` to build
a macOS app. **`make release` changes trainer resistance.** It does not publish software.

## Not yet tested

Try the HUD with your video player before riding: whether it stays above full-screen
video depends on the system, and Wayland usually ignores always-on-top requests.

If the trainer does not confirm its release at the end of a ride, the app tries once
more on the same trainer when enough time is left. If the warning remains, stop
pedalling and use **Release resistance**. It repeats the release on that trainer, even
after you select another one. Dismiss the warning only once the pedals are easy.
This has only been tested with a simulated trainer.

See the [hardware and software checklist](docs/DEVELOPMENT.md#not-yet-tested)
and [KICKR flat-road test](docs/KICKR-TEST.md). The flat test circuit
is synthetic and intended for indoor simulation only.
