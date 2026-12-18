# Desktop source build test plan

Use the [setup instructions](../README.md#run-from-source) on each desktop.
Run from the checkout root. Keep the terminal open and use one app at a time.
The demo checks need no trainer.

| Check | Action | Pass condition |
| --- | --- | --- |
| Fresh checkout | Run `make app` with no existing build. | Dependencies install and one app window opens. No **Fake trainer** badge. No installer is needed. |
| Demo | Quit, then run `make run-demo`. | No rebuild. **Fake trainer** appears. |
| Route | In Routes, import [flat-test.gpx](flat-test.gpx), choose **Route grade** and **Repeat until Stop**. Start riding. | Data updates. Grade stays at 0%. Crossing the start continues the ride. |
| Pause and stop | Pause for 20 seconds, resume, then stop and confirm. | Paused time is excluded from recorded time. Results remain stable and readable. |
| Reports | Open **Bike report**, then open the same ride in History. Try **Copy bike report**. | The same summary is available in both views. The demo may have unknown gears. |
| Restart | Quit, run `make run` and open History. | No compilation. The demo ride is absent from real history. |
| Rebuild | Quit, then run `make app-fake`. | The rebuild opens in simulated mode and the demo ride is still in History. |

## Optional hardware check

Quit demo mode. Use `make run` and **Devices → Check compatibility**. Skip
resistance tests on read-only devices. For the KICKR BIKE SHIFT follow the
[flat-road plan](KICKR-TEST.md). Stop if resistance is unexpected. Never
close the terminal to end a ride. Use **Stop** and verify release first.

## Feedback

For a build error, include the OS, output of `git rev-parse --short HEAD`,
`rustc -V`, `node -v`, `pnpm -v` and the first error. Redact personal paths.
For a connection problem use **Devices → Diagnostics → Refresh → Copy log**.
For a completed ride use **History → Bike report → Copy bike report**.
Review before sharing privately. Bike reports include weight and settings.
The app sends nothing automatically. No database or FIT file is needed.

## Maps and larger libraries

- **Maps** — Add a small section from a local extract. With another disposable
  section installed, choose **Show all**. Verify that both areas are outlined
  and named. Look for blue sections and green whole regions. Check **Find area**
  and the centre indicator on both Maps and Free ride.
- **Replacement** — Replace only a disposable section. Scroll below the first
  screen during import. The status should stay visible through the file reads,
  road writes and cleanup. The bar measures phases of work. Timing varies by region.
  Check the new area after completion. The other area must still be available.
- **Workout selection** — With several workouts imported, open **Workout…**
  on Free ride. Filter by name and select with the arrow keys and Enter.
  Confirm the selection carries over to Routes. Escape should leave the prior
  selection intact. Switching back to Route grade should clear it.
