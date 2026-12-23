import type { State } from "./api";

export function screen({ phase, release_ok, message, waiting }: State) {
  if (release_ok === false || (phase === "finished" && !release_ok)) return "failed";
  if (phase === "working") return "close";
  if (phase === "releasing") return "releasing";
  if (phase === "finished" || (phase === "idle" && release_ok)) return "over";
  if (phase === "idle") return message ? "not started" : "close";
  return phase === "riding" && waiting ? "waiting" : phase;
}

export function readings(ride: State) {
  const lost = ride.phase === "connecting" || ride.phase === "reconnecting";
  return {
    power: lost ? null : ride.power_3s_w,
    heart: lost ? null : ride.hr_bpm,
    cadence: lost ? null : ride.cadence_rpm?.toFixed(0) ?? null,
    grade: lost ? null : (ride.grade_pct > 0 ? "+" : "") + ride.grade_pct.toFixed(1),
    speed: lost ? null : ride.speed_kmh.toFixed(1),
  };
}

export function status(ride: State, error = "") {
  if (error) return error;
  if (ride.warning) return "Not being saved";
  if (ride.workout_done) return "Workout done";
  if (ride.route_done && !ride.free_ride) return "Route finished";
  return screen(ride) === "riding" ? "Riding" : "";
}
