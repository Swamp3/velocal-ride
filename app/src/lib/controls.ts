export const actions = {
  off: "Off",
  orientation: "Switch map orientation",
  reset: "Reset zoom",
  zoomIn: "Zoom in",
  zoomOut: "Zoom out",
  prevOption: "Turn choice · left",
  nextOption: "Turn choice · right",
} as const;

export const defaults = {
  leftFront: "off", leftBack: "off", prevOption: "prevOption",
  rightFront: "zoomIn", rightBack: "zoomOut", nextOption: "nextOption",
} as const;
export type Button = keyof typeof defaults;
export type Action = keyof typeof actions;
export type Layout = Record<Button, Action>;
export const mapLayout: Layout = { ...defaults, leftFront: "orientation", leftBack: "reset" };
export type MapAction = Exclude<Action, "off" | "prevOption" | "nextOption">;
export const shortcuts: Record<string, MapAction> = {
  m: "orientation", "0": "reset", z: "zoomOut", x: "zoomIn",
};

export const storageKey = "kickr-bike-controls-v1";

export function readLayout(): Layout {
  const layout: Layout = { ...defaults };
  try {
    const saved = JSON.parse(localStorage.getItem(storageKey) ?? "{}");
    for (const key of Object.keys(defaults) as Button[]) {
      const value = saved?.[key];
      if (typeof value === "string" && Object.hasOwn(actions, value)) layout[key] = value as Action;
    }
  } catch {
    // Storage unavailable or an invalid saved value. Keep the standard controls.
  }
  return layout;
}

// Consume every event once, including events dropped during a pause or dialog.
export function buttonReader(initial: number, layout: Layout) {
  let seen = initial;
  return (presses: { seq: number; action: Button }[], active: boolean, freeRide: boolean) => {
    const pending: Exclude<Action, "off">[] = [];
    for (const press of presses) {
      if (press.seq <= seen) continue;
      seen = press.seq;
      const action = layout[press.action];
      if (!active || !action || action === "off") continue;
      if (!freeRide && (action === "prevOption" || action === "nextOption")) continue;
      pending.push(action);
    }
    return pending;
  };
}
