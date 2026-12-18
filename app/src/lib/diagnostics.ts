/** Use a portable timestamp so a copied report is unambiguous across time zones. */
export function formatLog(text: string): string {
  return text.replace("Unix seconds", "UTC").replace(/^(\d+)  ([a-zA-Z]+)$/gm, (_, seconds, event) => {
    const time = new Date(Number(seconds) * 1000);
    const stamp = Number.isFinite(time.getTime()) ? time.toISOString().slice(0, 19).replace("T", " ") : "Unknown time";
    return stamp + "  " + event.replace(/([a-z])([A-Z])/g, "$1 $2").replace(/\bErg\b/g, "ERG");
  });
}
