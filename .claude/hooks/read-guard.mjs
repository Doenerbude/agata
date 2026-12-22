// PreToolUse hook (ADR-0043): stops reads that would print a large file into the context.
// Exit 2 blocks the call and shows the message to Claude. Any internal error lets the call pass.
// To read a whole file on purpose: Read with a `limit`, or add `# full-read` to the Bash command.
import { readFileSync, statSync } from "node:fs";
import { resolve } from "node:path";

const MAX_LINES = 400;
const NOT_TEXT = /\.(png|jpe?g|gif|webp|ico|pdf|ipynb)$/i;

function block(message) {
  console.error(`read-guard: ${message}`);
  process.exit(2);
}

function lines(path) {
  try {
    if (!statSync(path).isFile()) return 0;
    return readFileSync(path, "latin1").split("\n").length - 1;
  } catch {
    return 0;
  }
}

function checkRead({ file_path: path, limit }) {
  if (!path || limit || NOT_TEXT.test(path)) return;
  const n = lines(path);
  if (n > MAX_LINES) block(`${path} has ${n} lines. Find the symbol with grep -n, then Read with offset and limit.`);
}

function checkBash(command, cwd) {
  if (!command || command.includes("# full-read")) return;
  // Drop heredoc bodies: they are data, not commands.
  const code = command.replace(/<<-?\s*(['"]?)(\w+)\1([^\n]*)\n[\s\S]*?\n\s*\2(?=\n|$)/g, "<<HEREDOC$3");
  let dir = cwd;
  for (const segment of code.split(/&&|\|\||[;\n]/)) {
    const words = segment.trim().split(/\s+/).map((w) => w.replace(/^['"]|['"]$/g, ""));
    if (words[0] === "cd" && words[1]) dir = resolve(dir, words[1]);
    if (words[0] === "find" && words[1] === "/") block("`find /` searches the whole file system. Name a directory.");
    if (/[|<>]/.test(segment)) continue; // filtered or redirected
    if (words[0] === "cat") {
      const total = words.slice(1).filter((w) => !w.startsWith("-")).reduce((sum, w) => sum + lines(resolve(dir, w)), 0);
      if (total > MAX_LINES) block(`this cat prints ${total} lines. Find the symbol with grep -n, then print its range with sed -n.`);
    }
    const range = words[0] === "sed" && segment.match(/(\d+),(\d+)p/);
    if (range && range[2] - range[1] >= MAX_LINES) {
      const shown = Math.min(lines(resolve(dir, words.at(-1))), +range[2]) - range[1] + 1;
      if (shown > MAX_LINES) block(`this sed prints ${shown} lines. Print the range you need.`);
    }
  }
}

try {
  const input = JSON.parse(readFileSync(0, "utf8"));
  if (input.tool_name === "Read") checkRead(input.tool_input);
  if (input.tool_name === "Bash") checkBash(input.tool_input.command, input.cwd ?? process.cwd());
} catch {
  // A broken guard must not stop the work.
}
