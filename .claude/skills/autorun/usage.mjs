// Prints one line: `ok <n>%`, `stop <n>% resets <time>` or `unknown <reason>`.
// Usage: node usage.mjs [path to usage.json]
import { readFileSync } from "node:fs";

const STOP_AT = 90;
const MAX_AGE = 900; // seconds

try {
  const u = JSON.parse(readFileSync(process.argv[2] ?? ".claude/autorun/usage.json", "utf8"));
  const now = Date.now() / 1000;
  const windows = [u.five_hour, u.seven_day].filter((w) => w && !(w.resets_at && w.resets_at <= now));
  const max = Math.max(0, ...windows.map((w) => w.used));
  const full = windows.filter((w) => w.used >= STOP_AT);
  if (full.length) {
    const reset = Math.max(...full.map((w) => w.resets_at ?? 0));
    console.log(`stop ${Math.round(max)}% resets ${reset ? new Date(reset * 1000).toISOString() : "unknown"}`);
  } else if (now - u.updated_at > MAX_AGE) console.log(`unknown: value is ${Math.round((now - u.updated_at) / 60)} minutes old`);
  else console.log(`ok ${Math.round(max)}%`);
} catch {
  console.log("unknown: no usage.json yet");
}
