// Run from the repository root with `make icons`. Normal builds use the checked-in assets.
import { execFileSync } from "node:child_process";
import { copyFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const mark = readFileSync("app/src/assets/velocal.svg", "utf8");
const out = resolve("target/desktop-icons");
const files = ["32x32.png", "128x128.png", "128x128@2x.png", "icon.png", "icon.ico", "icon.icns"];

// Keep the standard macOS inset. Windows and Linux use more of the small icon canvas.
function generate(platform, inset) {
  const size = 1024 - inset * 2;
  const dir = resolve(out, platform);
  const input = resolve(out, platform + ".svg");
  mkdirSync(dir, { recursive: true });
  // macOS may replace a light icon background with a dark one in the switcher.
  // Keep the rider bright on both the original and the system-rendered surface.
  const macOS = platform === "mac";
  const colors = macOS ? ["#25454a", "#10262b", "#071619"] : ["#dbff89", "#c1f56b", "#93e852"];
  const ink = macOS ? "#c1f56b" : "#10262b";
  const symbol = mark.replace(/^[^>]+>/, `<g fill="${ink}">`).replace("</svg>", "</g>");
  writeFileSync(input, `<svg xmlns="http://www.w3.org/2000/svg" width="1024" height="1024" viewBox="0 0 1024 1024">
    <defs>
      <linearGradient id="tile" x1="25%" y1="0%" x2="75%" y2="100%">
        <stop stop-color="${colors[0]}"/>
        <stop offset="0.48" stop-color="${colors[1]}"/>
        <stop offset="1" stop-color="${colors[2]}"/>
      </linearGradient>
    </defs>
    <g transform="translate(${inset} ${inset}) scale(${size / 100})">
      <rect width="100" height="100" rx="23" fill="url(#tile)"/>
      ${symbol}
    </g>
  </svg>`);
  execFileSync(process.execPath, [
    "app/node_modules/@tauri-apps/cli/tauri.js", "icon", input, "--output", dir,
  ], { stdio: "inherit" });
  return dir;
}

const desktop = generate("desktop", 16);
const mac = generate("mac", 100);
for (const file of files) {
  copyFileSync(resolve(file === "icon.icns" ? mac : desktop, file), resolve("app/src-tauri/icons", file));
}
