// The training plan's dates. Days are local `YYYY-MM-DD` strings, as the store keeps them.

/** What `nextPlanned` and `isMissed` need of a planned entry. */
export interface PlanDay {
  day: string;
  name: string;
  status: string;
}

const pad = (n: number) => String(n).padStart(2, "0");

/** The local day of `date`, from its local parts: `toISOString` would give the UTC day. */
export const localDay = (date = new Date()): string =>
  `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())}`;

/** The first entry still planned for `today` or later, by day, then name. */
export const nextPlanned = <T extends PlanDay>(entries: T[], today: string): T | null =>
  entries
    .filter((e) => e.status === "planned" && e.day >= today)
    .sort((a, b) => a.day.localeCompare(b.day) || a.name.localeCompare(b.name))[0] ?? null;

/** Planned but not ridden before today. Not stored: it follows from the day. */
export const isMissed = (entry: PlanDay, today: string): boolean => entry.status === "planned" && entry.day < today;

// Day arithmetic in UTC, so a change to summer time never skips or repeats a day.
const fromDay = (day: string) => {
  const [y, m, d] = day.split("-").map(Number);
  return new Date(Date.UTC(y, m - 1, d));
};
const toDay = (date: Date) => `${date.getUTCFullYear()}-${pad(date.getUTCMonth() + 1)}-${pad(date.getUTCDate())}`;

/** The weeks showing `month` (1 to 12) of `year`, Monday first: 4 to 6 rows of 7 days. */
export function monthGrid(year: number, month: number): string[][] {
  const first = new Date(Date.UTC(year, month - 1, 1));
  const days = new Date(Date.UTC(year, month, 0)).getUTCDate();
  const before = (first.getUTCDay() + 6) % 7;
  const weeks: string[][] = [];
  for (let i = 0; i < Math.ceil((before + days) / 7) * 7; i++) {
    if (i % 7 === 0) weeks.push([]);
    weeks[weeks.length - 1].push(toDay(new Date(Date.UTC(year, month - 1, 1 + i - before))));
  }
  return weeks;
}

const WEEKDAYS = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/** "Today", "Tomorrow", or "Thu 17 Dec". */
export function dayLabel(day: string, today: string): string {
  if (day === today) return "Today";
  const tomorrow = fromDay(today);
  tomorrow.setUTCDate(tomorrow.getUTCDate() + 1);
  if (day === toDay(tomorrow)) return "Tomorrow";
  const date = fromDay(day);
  return `${WEEKDAYS[date.getUTCDay()]} ${date.getUTCDate()} ${MONTHS[date.getUTCMonth()]}`;
}

/** "December 2026". */
export const monthTitle = (year: number, month: number): string =>
  new Date(Date.UTC(year, month - 1, 1)).toLocaleString("en-GB", { month: "long", year: "numeric", timeZone: "UTC" });

const count = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** The status line after a read: "Calendar read: 1 workout, 4 skipped (see Calendar)". */
export const readSummary = (workouts: number, skipped: number): string =>
  `Calendar read: ${count(workouts, "workout", "workouts")}` + (skipped ? `, ${skipped} skipped (see Calendar)` : "");

/** "45 min", "1 h", "1 h 08". */
export function durationLabel(seconds: number): string {
  const minutes = Math.max(1, Math.round(seconds / 60));
  if (minutes < 60) return `${minutes} min`;
  const rest = minutes % 60;
  return `${Math.floor(minutes / 60)} h${rest ? ` ${pad(rest)}` : ""}`;
}

/**
 * How many of a day's `total` items a cell shows when `fit` lines fit, and how many hide
 * behind "+N more", which takes one of the lines.
 */
export const cellFit = (total: number, fit: number): { shown: number; more: number } =>
  total <= fit ? { shown: total, more: 0 } : { shown: fit - 1, more: total - fit + 1 };
