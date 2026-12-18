// Synthetic loop around an open stretch of the Tempelhof airfield in Berlin.
// This is a simulator example, not navigation data or a recorded ride.
export function demoTrack() {
  const points = Array.from({ length: 121 }, (_, i) => {
    const angle = 2 * Math.PI * i / 120;
    const lat = (52.473 + 0.003 * Math.cos(angle)).toFixed(6);
    const lon = (13.402 + 0.006 * Math.sin(angle)).toFixed(6);
    const elevation = (48 + 6 * Math.sin(angle) ** 2).toFixed(2);
    return `<trkpt lat="${lat}" lon="${lon}"><ele>${elevation}</ele></trkpt>`;
  });
  return `<gpx version="1.1" creator="Velocal Ride" xmlns="http://www.topografix.com/GPX/1/1"><trk><trkseg>${points.join("")}</trkseg></trk></gpx>`;
}
