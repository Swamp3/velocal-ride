# Velocal Ride interface

## Identity

![Velocal Ride wordmark, app icon sizes and colours](docs/velocal-ride.png)

The [V Rider mark](app/src/assets/velocal.svg) uses the V as a bike frame.
The open wheels separate the frame from the road at small sizes. Keep the
rider and both wheels together. Use lime `#c1f56b` on dark surfaces and deep
teal `#10262b` on light surfaces. In the wordmark, keep Velocal and Ride on
one line in bold system type with Ride in lime on dark backgrounds.

Windows, Linux and the README use the dark rider on a lime tile. The Mac
icon uses a lime rider on deep teal so it remains legible when macOS darkens
the background. Keep the larger transparent Mac margin and omit text from
all icon tiles. Run `make icons`
after editing the SVG and commit all six desktop assets together. Run
`make build-app` to refresh the bundle after quitting the previous build.

## Interface

The evening road illustration belongs to the free ride entry point. Keep live charts and maps free of decorative backgrounds. The dark blue-green shell and lime selection colour distinguish navigation and actions from the seven fixed training zones. Use red for warnings and stop actions, orange for turn directions.

Use system type with tabular figures and sentence case. Pair line icons with visible labels. Keep the primary ride action next to its route and the trainer choice above the list. At widths below 1000 px the sidebar becomes a two-row header. During a ride the map takes the whole window and metrics stay anchored to the edges.

Put page-level actions in the header, aligned to the trailing edge. Keep actions tied
to an individual route or row next to that item. Put dialog actions together in a trailing
footer, with Cancel before the action that confirms. Put recovery ahead of routine actions
if trainer release failed.

Verify at 800 × 600 and 1100 × 820, including empty and populated libraries, a planned workout, and a running workout. Preserve the trainer release action, attribution, visible focus and keyboard access.
