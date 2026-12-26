// Status line: shows the model and the usage limits, and stores the limits in
// .claude/autorun/usage.json so that /autorun can stop in time (ADR-0044).
// Claude Code sends rate_limits only for some plans and only after the first answer.
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

try {
  const input = JSON.parse(readFileSync(0, "utf8"));
  const limit = (w) => (typeof w?.used_percentage === "number" ? { used: w.used_percentage, resets_at: w.resets_at ?? null } : null);
  const usage = { five_hour: limit(input.rate_limits?.five_hour), seven_day: limit(input.rate_limits?.seven_day) };
  const show = (w, label) => (w ? `${label} ${Math.round(w.used)}%` : null);
  console.log([input.model?.display_name, show(usage.five_hour, "5h"), show(usage.seven_day, "7d")].filter(Boolean).join(" · "));
  if (usage.five_hour || usage.seven_day) {
    const dir = join(input.workspace?.project_dir ?? process.cwd(), ".claude", "autorun");
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "usage.json"), JSON.stringify({ ...usage, updated_at: Math.floor(Date.now() / 1000) }));
  }
} catch {
  // The status line must never fail.
}
