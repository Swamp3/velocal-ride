# KICKR BIKE SHIFT · flat-road check

The aim is to see whether resistance stays consistent as speed settles and
after a pause. A gear number alone cannot establish equal effort across apps.

## Set up

1. Quit any demo session and close Zwift, Companion and other trainer apps.
   Wake the bike. From the project root, use `make run` to open the
   last built app. Confirm there is no **Fake trainer** badge.
2. In Devices, select your bike and click **Check compatibility**. Confirm
   grade simulation is available. If it reports read-only, skip the resistance
   test and check Diagnostics.
3. Check Profile weight, bike weight, CdA, rolling resistance and difficulty.
   Leave them unchanged throughout.
4. In Routes, import [flat-test.gpx](flat-test.gpx). Choose **Route grade**,
   enable **Repeat until Stop** and start. Leave workouts and ERG hold off.
   The route should stay at 0% even across laps.

## Compare steady efforts

Start gently. Pick a comfortable cadence you can repeat. Stop if resistance
is unexpected. Do not push through a sudden change to complete a test.

| Segment | Action |
| --- | --- |
| A | Ride in 2/7 for 3 minutes at your chosen cadence. |
| Pause | Pause for about 20 seconds. Check whether the pedals ease. |
| B | Resume in 2/7 for 3 minutes at the same cadence. |
| C | If comfortable, switch to 2/9 for 2 minutes at the same cadence. |
| D | Return to 2/7 for 2 minutes. |

Skip C and D if needed. No readings to write down. If the gear is missing,
the report shows “unknown” until the bike sends it. The app's simulated speed
can differ from the bike's internal speed.

## Finish

Click **Stop** and confirm. Check that the pedals become easy. If they stay
heavy, stop pedalling and follow the app's release guidance. Use **Release
resistance** if needed, and do not resume until the trainer feels normal.

Open **Bike report** on the results screen or in **History**. The app saves
averages for up to 30 active seconds per row, splitting at gear changes,
pauses, lap crossings and other events. Compare settled 2/7 rows before and
after the pause, then after the return from 2/9. Check reported cadence
alongside watts. Release status records command acknowledgements only.

From the project directory, `make bike-report` prints the latest real ride's
summary. You can simply ask Codex to read it after the test. Nothing uploads
automatically. **Copy bike report** includes weight and settings, so review
before sharing. Only pedal feel, comparisons with Zwift and bike-side settings
that Bluetooth does not expose need your input.

After this baseline, the [extended checklist](RELEASE.md#bike-checks) covers
terrain, workouts, controls, reconnect and other ways of ending a ride.
