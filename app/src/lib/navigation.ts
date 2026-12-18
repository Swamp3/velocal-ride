export const groups = [
  { label: "Ride", pages: ["Routes", "Free ride"] },
  { label: "Training", pages: ["Workouts", "Calendar", "History"] },
  { label: "Setup", pages: ["Maps", "Devices", "Controls", "Profile"] },
] as const;
export type Page = (typeof groups)[number]["pages"][number];
export const panels = ["Rider & bike", "Map services", "Training calendar", "Places", "Privacy", "Diagnostics", "About"] as const;
export type Panel = (typeof panels)[number];

type Destination = { page: Page; panel?: Panel; detail: string; keywords?: string };
const destinations: Destination[] = [
  { page: "Routes", detail: "Import GPX or repeat a saved ride", keywords: "start lap circuit criterium loop" },
  { page: "Free ride", detail: "Choose a start, destination or round trip", keywords: "plan route distance loop" },
  { page: "Workouts", detail: "Find or import a workout", keywords: "zwo erg mrc intervals training" },
  { page: "Calendar", detail: "See planned training sessions", keywords: "schedule" },
  { page: "History", detail: "Ride stats, power records and FIT export", keywords: "analytics report statistics review" },
  { page: "Maps", detail: "Download or update road regions", keywords: "coverage offline osm pbf import" },
  { page: "Devices", detail: "Connect a trainer or heart rate strap", keywords: "bluetooth pair scan sensor hr ftms compatibility" },
  { page: "Controls", detail: "Bike buttons and keyboard shortcuts", keywords: "kickr steer zoom shifter handlebars" },
  { page: "Profile", panel: "Rider & bike", detail: "Weight, FTP, difficulty and heart rate zones", keywords: "kg power hr settings" },
  { page: "Profile", panel: "Privacy", detail: "Local data and online services", keywords: "storage network delete credentials" },
  { page: "Profile", panel: "Diagnostics", detail: "Review and copy the local event log", keywords: "debug logs support troubleshooting connection" },
  { page: "Profile", panel: "About", detail: "Installed version and software updates", keywords: "version update upgrade download release" },
  { page: "Profile", panel: "Places", detail: "Home and saved starting points", keywords: "locations default" },
  { page: "Profile", panel: "Map services", detail: "Satellite imagery and contact details", keywords: "esri key" },
  { page: "Profile", panel: "Training calendar", detail: "Connect an iCal feed", keywords: "schedule sync calendar url" },
];

export function findPages(query: string) {
  const words = query.toLowerCase().trim().split(/\s+/);
  return destinations.filter(({page, panel, detail, keywords}) => {
    const text = [page, panel, detail, keywords].join(" ").toLowerCase();
    return words.every(word => text.includes(word));
  });
}
