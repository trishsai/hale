// Writes THIRD-PARTY-NOTICES.txt from the exact crates and packages that ship in the app.
// Run after changing dependencies: node scripts/notices.mjs
import { execFileSync } from "node:child_process";
import { readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const cargo = (...a) => execFileSync("cargo", a, { cwd: root, maxBuffer: 1 << 28, stdio: ["ignore", "pipe", "inherit"] }).toString();
const used = new Set();
for (const t of ["aarch64-apple-darwin", "x86_64-apple-darwin", "x86_64-pc-windows-msvc"]) {
  for (const l of cargo("tree", "-p", "backproof", "-e", "normal", "--target", t, "--prefix", "none", "--format", "{p}").split("\n")) {
    const m = l.match(/^(\S+) v(\S+)/);
    if (m) used.add(`${m[1]} ${m[2]}`);
  }
}
const texts = new Map(); // licence text -> names
const add = (text, name) => texts.set(text, [...(texts.get(text) ?? []), name]);
const licenceFiles = (dir) => readdirSync(dir).filter((f) => /^(licen[sc]e|copying|notice|unlicense)/i.test(f) && !/\.(rs|html)$/.test(f));
const clean = (s) => s.replace(/\r\n/g, "\n").trim();
const missing = [];
for (const p of JSON.parse(cargo("metadata", "--format-version", "1")).packages) {
  const id = `${p.name} ${p.version}`;
  if (!used.has(id) || !p.source) continue;
  const dir = dirname(p.manifest_path);
  const found = licenceFiles(dir).filter((f) => { try { readFileSync(join(dir, f)); return true; } catch { return false; } });
  if (found.length) for (const f of found) add(clean(readFileSync(join(dir, f), "utf8")), `${id} (${p.license})`);
  else missing.push(`${id}: ${p.license}, ${p.repository ?? "no repository listed"}`);
}
for (const n of ["preact", "@preact/signals", "@preact/signals-core", "@tauri-apps/api"]) {
  const dir = join(root, "ui", "node_modules", n), p = JSON.parse(readFileSync(join(dir, "package.json")));
  const f = licenceFiles(dir);
  if (f.length) for (const x of f) add(clean(readFileSync(join(dir, x), "utf8")), `${n} ${p.version} (${p.license})`);
  else missing.push(`${n} ${p.version}: ${p.license}`);
}
const line = "=".repeat(78);
const out = [
  "THIRD-PARTY NOTICES", "",
  "Backproof is distributed under the MIT License. It includes the software below.", "",
  line, "Restic 0.20.0, an unmodified official build, runs as a separate program.", "Source: https://github.com/restic/restic/tree/v0.20.0", line, "",
  clean(readFileSync(join(root, "licenses", "restic.txt"), "utf8")), "",
  "Restic itself is built from the Go standard library and these modules. Their licences are", "in the source of each module at the version shown.", "",
  clean(readFileSync(join(root, "licenses", "restic-modules.txt"), "utf8")), "",
  line, "Archivo typeface", line, "", clean(readFileSync(join(root, "ui", "src", "fonts", "OFL.txt"), "utf8")), "",
  ...[...texts].sort((a, b) => b[1].length - a[1].length).flatMap(([t, names]) => [line, ...[...new Set(names)].sort(), line, "", t, ""]),
  line, "Packages that name their licence but do not include its text", line, "", ...missing.sort(), "",
];
writeFileSync(join(root, "THIRD-PARTY-NOTICES.txt"), out.join("\n"));
console.log(`${used.size} crates, ${texts.size} licence texts, ${missing.length} without a text`);
