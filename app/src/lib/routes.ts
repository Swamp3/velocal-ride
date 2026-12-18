import type { RouteInfo } from "./api";

/** "Ridden 3× · last 12 Dec", with the year when it is not this year's. */
export function ridden(route: Pick<RouteInfo, "rides" | "last_ridden_unix">, now = new Date()): string {
  if (route.rides === 0 || route.last_ridden_unix === null) return "Not ridden yet";
  const last = new Date(route.last_ridden_unix * 1000);
  const date = last.toLocaleDateString("en-GB", {
    day: "numeric",
    month: "short",
    year: last.getFullYear() === now.getFullYear() ? undefined : "numeric",
  });
  return `Ridden ${route.rides}× · last ${date}`;
}

/** The rider's routes, last ridden first then newest import; free rides newest first. */
export function split<T extends Pick<RouteInfo, "id" | "kind" | "last_ridden_unix">>(routes: T[]) {
  const yours = routes
    .filter((r) => r.kind !== "free_ride")
    .sort((a, b) => (b.last_ridden_unix ?? -Infinity) - (a.last_ridden_unix ?? -Infinity) || b.id - a.id);
  const free = routes.filter((r) => r.kind === "free_ride").sort((a, b) => b.id - a.id);
  return { yours, free };
}

export type RouteOrder = "recent" | "name" | "length" | "ascent";

/** Sort a filtered copy so returning to Recent restores the order from split. */
export function filterRoutes(routes: RouteInfo[], query: string, order: RouteOrder): RouteInfo[] {
  const term = query.trim().toLowerCase();
  const matches = routes.filter((route) => route.name.toLowerCase().includes(term));
  if (order === "length") matches.sort((a, b) => a.length_m - b.length_m);
  if (order === "ascent") matches.sort((a, b) => a.ascent_m - b.ascent_m);
  if (order === "name") matches.sort((a, b) => a.name.localeCompare(b.name));
  return matches;
}
