import type { Phase } from "./api";

export function shouldCheckAtLaunch(
  optedIn: boolean,
  attempted: boolean,
  phase: Phase | undefined,
  busy: boolean,
): boolean {
  return optedIn && !attempted && phase === "idle" && !busy;
}
