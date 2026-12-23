# Changelog

Each published version, including prereleases and hotfixes, gets a dated entry.
Use the categories Added, Changed, Deprecated, Removed, Fixed, Security and
Known issues where relevant. No version has been released yet.

## [Unreleased]

### Added

- Ride HUD: a small window with live numbers, workout target and step time above other
  apps. Hide keeps recording. Stop asks first. After a failed release it warns about
  heavy pedals and offers another attempt. Wayland may ignore always-on-top.
- Windows and Linux stay awake during a ride, as macOS did.
- `TRAINER=fake-asleep` simulates a trainer that the first manual release cannot find.
- Device report: a text file about a trainer that does not work, with an optional control
  test. The Windows test ZIP has `device-report.cmd` for it, the Linux one
  `velocal-trainer`. From source, run `make device-report`.

### Changed

- Quitting or closing the window during a ride asks first. **Stop and quit** saves the
  ride, releases the trainer and exits in one step. If the release or a save fails, or
  the release takes over 30 s, the app stays open and says what to do. The next quit exits.
- If the trainer does not confirm its release at the end of a ride, the app and CLI try
  once more on the same trainer when enough time is left. An unresolved warning survives
  Done and device checks and blocks new rides until it is released or dismissed.
- **Release resistance** repeats an unconfirmed release on the same trainer, whatever is
  selected now, and searches again for a trainer that was never found.
- **Release resistance** and `make release` send no power target to a grade-only trainer
  and use the lowest supported watts of an ERG trainer.
- After a command without an answer, the remaining release commands wait 1 s instead of 5 s.
- The Windows app opens without a console window and shows startup errors in a dialog.
- The update notice and the automatic update check wait while a release is unconfirmed.
- Full checks run on macOS, Windows and Linux for pull requests that are ready for review.
  Desktop builds start by hand only.

### Fixed

- `make bike-report` works after the app was closed.
- Connecting a heart rate sensor on Windows no longer requires that it is already
  connected. Checked against the Bluetooth library's source, not on a PC.

### Security

- GitHub Actions are pinned to commit SHAs.

### Known issues

- The HUD, quit question and release retry were tested with a simulated trainer only, on
  macOS and in a virtual Linux desktop. They have not been tried on Windows.
- The device report was tested with a simulated trainer only, not over Bluetooth.

## [0.1.0-alpha.1] - 2026-12-18

First alpha candidate. This entry records draft preparation; it is not a
public release announcement.

### Added

- Profile → About shows the installed version and build revision when available.
  Check for published updates manually or opt into one idle check per launch.
  Updates are never downloaded, installed or restarted automatically.
- Desktop CI artifacts include platform and version information and checksums.
  The release workflow can attach the verified Apple Silicon candidate to an
  unpublished prerelease draft.

- Persistent import progress through road replacement, including road counts and cleanup.
- Installed road boundaries and area names during ride setup and on the ride map.
- Searchable workout, map, saved place and ride comparison pickers. Route and workout
  previews load as they enter view.

- Desktop source builds with `make app` on macOS, Windows and Linux.
  Use `make build-app` to compile without launching.

- Automatic local bike reports in ride results and History, with timed gear
  comparisons, pauses, circuit laps, connection events and trainer release status.

- Weekly CycloneDX inventory comparison and local `make weekly-inventory` report.
- Reopen the last macOS build with `make run` or `make run-demo` and follow the KICKR flat-road checklist.
- Local diagnostics with a 200-event limit, readable UTC timestamps, copy and clear actions.
- Matching macOS application and source archives, build metadata and SHA-256 checksums.
- CycloneDX dependency inventory with automated lockfile and dependency graph checks.

- Desktop route rides, GPX import, repeating circuits, local road planning and free rides.
- Structured workouts, calendar imports, ride history, detailed reports and FIT export.
- Bluetooth FTMS compatibility checks, heart rate sensors and configurable KICKR BIKE buttons.
- Page and settings search, keyboard shortcuts and a simulated trainer for testing.

### Changed

- Replaced accent stripes and selection outlines with tinted surfaces and contextual cues.

- Unified the sidebar, favicon and desktop app icons around the V Rider mark.

- Reconnect to the same Bluetooth peripheral during a ride.
- Use read-only rides when compatible grade control is unavailable.
- Use the platform's data and downloads directories while retaining existing macOS ride data.
- New profiles have no default contact. Standard builds only accept local coordinates for home.

### Fixed

- Improved macOS app switcher contrast with a lime rider on deep teal.

- Restore the configured wind and rolling resistance after a flat start, resume or reconnect.
- Keep the ride report and selected chart stable across trainer polls.

### Security

- Remap the local home directory in macOS candidate builds and check the executable before archiving.

### Known issues

- Physical resistance and release checks on the KICKR BIKE SHIFT are pending for this build.
- Windows and Linux remain experimental. Mobile platforms are outside the desktop release.
- The app stores the optional calendar address and satellite key in the local database.
