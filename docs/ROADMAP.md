# Desktop roadmap

The first candidate is **0.1.0-alpha.1** for Apple Silicon macOS. No public binary
release has been made. The project is source-available under Apache License
2.0 with the Commons Clause condition. See the [licensing notes](LICENSING.md).
The KICKR BIKE SHIFT is the only bike available for local verification. The rider
has used the app and reported unusually low sustained resistance. Reproducing
that observation takes priority over adding features.

## 1. Establish the resistance baseline

Offline tests cover the corrected road drag and rolling resistance commands
after a flat start, pause and reconnect. Physical verification is pending.
Keep the current still-air model in `crates/core/src/physics.rs` through the
baseline test. Record measured watts, gear, cadence and time before and after
the pause. Keep the existing easy targets before release.

**Done when** automated tests cover flat roads, climbs, descents and transitions,
and the rider has completed the [bike checks](RELEASE.md#bike-checks).
Record any discrepancy between simulated road speed and trainer speed. A gear
number alone cannot establish equal power across apps.

## 2. Prepare a macOS alpha

Use the existing Tauri app, local SQLite store, fake trainer and synthetic trainer fixtures.
Review redistributable assets, licenses, privacy, credentials and service usage.
Prepare a source archive and packaged app from the same clean revision. Include
SHA-256 checksums, license materials, known limitations and instructions to run
from source. Test installation, first ride and an upgrade using a copy of existing
ride data. Reproduce a dropped connection with the fake trainer and confirm
local diagnostics explain the sequence without disclosing rider details.

**Done when** the [release checklist](RELEASE.md) has evidence for the candidate,
the changelog names known limitations, and the maintainer has reviewed the
artifact. Publishing needs a separate decision.

## 3. Add desktop platforms one at a time

Start with Windows, then Linux. Share the simulation and FTMS ride loop. Isolate
shutdown, file selection, downloads, application data paths, sleep prevention
and credential storage behind platform-specific implementations. Keep optional
integrations disabled where secure storage is unavailable.

**Done when** each target has its own native build, installer, fake ride and
real Bluetooth ride record covering disconnect and release. A passing build
alone earns a build status. Document hardware support by tested combination
of OS, trainer and firmware. Community reports can extend that list.

## 4. Prepare for stable use

Exercise upgrades and recovery, document backup and restore, and review reports
from actual rides before promoting a stable version. Prioritize failures that
affect resistance, lost recordings and compatibility.

**Done when** the production candidate passes the release checklist on every
advertised platform and the maintainer accepts the remaining known issues.

Mobile, ANT+, multiplayer and automatic updates are outside this desktop alpha.

## Experiment after the baseline · optional real-world wind

The alpha models aerodynamic drag in still air. First simulate a fixed wind on
a stored route using synthetic data, with no change to physical resistance.
Use the route heading and a wind direction expressed as the direction the wind
comes from. Project the wind onto the heading, adding a headwind to road speed
and subtracting a tailwind. Use relative air speed in the existing drag term
only. Recompute heading around turns and on each lap. Leave crosswind handling,
gusts, terrain shelter and weather-dependent rolling resistance out of the trial.

If that experiment is useful, add an opt-in weather lookup in the Tauri app.
Review the provider's redistribution rules, request limits, caching and required
credits first. Explain the approximate location sent before requesting weather.
Start with one rounded location for the route, no track upload or rider data,
and label the wind as a regional estimate with an observation time. Never log
locations. Use a short-lived cache and return smoothly to still air on expiry.
A fetch must never block the Rust ride loop, reconnect or release.

**Done when** offline tests show unchanged still-air results, opposing effects
on the two legs of an out-and-back, no longitudinal effect from perpendicular
wind and a predictable fallback on stale or malformed data. Turning the option
off must prevent all weather requests. Keep ERG targets unchanged. Any later
FTMS wind control needs separate tests of sign, limits, gradual transitions
and safe release on each supported trainer before enabling it.
