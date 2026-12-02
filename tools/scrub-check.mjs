#!/usr/bin/env node
// Scrub check: blocks commits that contain personal data. Dependency-free.
// Scans staged text files (or the files given as arguments) for terms listed in personal/scrub-terms.txt
// (one per line, # comments) and for generic leaks: drive paths, user profile paths, email addresses.
// Exits 1 with file:line:col for every hit. Fix the file; do not weaken the check.
import { execSync } from "node:child_process";
import { readFileSync, existsSync } from "node:fs";

const SKIP = [/^target\//, /^prototype\/.*\.min\./, /\.(png|jpe?g|vox|wav|ogg|ico|lock)$/i];
let terms = [];
if (existsSync("personal/scrub-terms.txt")) {
  terms = readFileSync("personal/scrub-terms.txt", "utf8").split(/\r?\n/).map(s => s.trim()).filter(s => s && !s.startsWith("#"));
}
const generic = [
  [/\b[A-Za-z]:[\\/](?:Users|Workspace|Documents|home)[\\/]/g, "absolute Windows path"],
  [/\/(?:Users|home)\/[a-z0-9_.-]+\//gi, "user profile path"],
  [/[A-Za-z0-9._%+-]+@(?!users\.noreply\.github\.com)[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "email address"],
];

let files = process.argv.slice(2);
if (!files.length) {
  files = execSync("git diff --cached --name-only --diff-filter=ACMR", { encoding: "utf8" }).split("\n").filter(Boolean);
}
let hits = 0;
for (const f of files) {
  if (SKIP.some(r => r.test(f)) || !existsSync(f)) continue;
  let text;
  try { text = readFileSync(f, "utf8"); } catch { continue; }
  if (text.includes("\u0000")) continue;
  text.split(/\r?\n/).forEach((line, n) => {
    const lower = line.toLowerCase();
    for (const t of terms) {
      let i = lower.indexOf(t.toLowerCase());
      while (i >= 0) { console.log(`${f}:${n + 1}:${i + 1}: personal term "${t}"`); hits++; i = lower.indexOf(t.toLowerCase(), i + 1); }
    }
    for (const [re, what] of generic) {
      re.lastIndex = 0;
      let m;
      while ((m = re.exec(line))) { console.log(`${f}:${n + 1}:${m.index + 1}: ${what} "${m[0]}"`); hits++; }
    }
  });
}
if (hits) { console.log(`scrub-check: ${hits} problem(s). Commit blocked.`); process.exit(1); }
