# Ride data and connected services

The desktop preview needs no Velocal account. Ride history and analytics are
local. The app does not upload rides to a Velocal server. The optional AI review
commands are excluded from this build.

## Stored locally

- The application data directory is `~/Library/Application Support/velocal-trainer`
  on macOS, `%LOCALAPPDATA%\velocal-trainer` on Windows and
  `$XDG_DATA_HOME/velocal-trainer` (normally `~/.local/share/velocal-trainer`) on Linux.
- `rides.db` contains settings, device names, workouts, routes, saved locations,
  ride samples and any heart rate data received. Demo rides use `fake.db`.
  Road regions and terrain caches can be shared across these modes.
- When a ride ends, its database also stores a bike report with rider and bike
  weights, simulation settings, trainer family, numeric firmware if available,
  averaged readings, reported gears, button and connection events and release
  status. It omits heart rate, coordinates, names and raw Bluetooth data.
  Clearing Diagnostics leaves ride history and bike reports intact.
- `diagnostics.json` keeps up to 200 local events shared by demo and real rides.
  Events contain timestamps and fixed event labels, not device names, location,
  sensor measurements, URLs, keys or raw Bluetooth packets. Nothing uploads
  automatically. Review the log before using Copy in Profile → Diagnostics.
- The development-only `make capture` command records raw trainer notifications
  to the local, Git-ignored `trainer-recordings/` directory. It does not upload
  them. Delete the files separately when you no longer need them.
- The device report (`device-report.cmd`, `velocal-trainer report` or
  `make device-report`) writes `velocal-device-report-<time>.txt` to the current folder
  and sends nothing. It holds the trainer's model, firmware, services and raw values,
  including power, cadence and any heart rate the trainer passes on. It omits the serial
  number, Bluetooth address, the ID in the device name and other devices. Maker-specific
  raw values can hold more, so read the file before sharing it.
- The private calendar URL and Esri key are optional and stored without database
  encryption. Anyone who can read the file may be able to use them. Use a dedicated
  training calendar and a restricted provider key, or leave these features unset.
- The webview keeps button assignments, view preferences and cached resources.
  Exported FIT files in Downloads may include a route, timestamps and heart rate.

## Network access

| Feature | Provider and information |
| --- | --- |
| Map display | OpenFreeMap receives tile requests that reveal approximate map areas. |
| Road downloads | Geofabrik receives region requests, including periodic checks for newer files. Local imports read files on the device. |
| Elevation | Mapterhorn receives tile coordinates. Terrain tiles are cached locally. |
| Home place | Standard builds parse coordinates locally. A private build with the private-geocoding feature sends a typed place name to Nominatim only on Find. |
| Satellite | With a configured key and imagery enabled, Esri receives requests for the viewed area and the key. |
| App updates | Profile → About checks the public Velocal Ride release list on GitHub when asked or once per app launch when idle if enabled in About (off by default). No rider data, settings or credentials are sent. There is no automatic download, installation or restart. |
| Calendar | When configured, the app requests the saved feed at startup, after setup and on refresh. |

Network providers see the requesting IP address. A contact supplied under
Profile → Map services can accompany map, terrain and search requests. New
profiles start with an empty contact. Existing profiles keep their saved value.

## Remove or back up data

Clear optional services in Profile and revoke private URLs or keys through their
providers. Clear log in Profile → Diagnostics removes diagnostic events without
removing rides or settings. To back up, quit the app fully and copy the application data directory
to private storage. To restore, quit first, retain a copy of the current directory
and restore the complete backup with a compatible app version. A FIT export alone
does not restore the app. Removing the data directory after quitting removes local
ride databases and map caches. Separately remove exports, backups and any webview
site data. Local deletion cannot remove copies previously sent to other services.
