// Downloads the pinned Restic release and verifies its SHA-256 before use.
// Usage: node scripts/fetch-restic.mjs [target-triple]
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, renameSync, rmSync, writeFileSync, copyFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const VERSION = "0.20.0";
// From https://github.com/restic/restic/releases/download/v0.20.0/SHA256SUMS
const BUILDS = {
  "aarch64-apple-darwin": ["darwin_arm64.bz2", "0962c515acd9fb6937a658e9d8505200f72a6a0c6a2d334c0290b8002377dfb7"],
  "x86_64-apple-darwin": ["darwin_amd64.bz2", "21f0070ef2bc6f3da2e33c070628e3e026e5237ba5fcddb1f9e0e8cabdd809d5"],
  "x86_64-pc-windows-msvc": ["windows_amd64.zip", "bba9061c3dce081701ab353ec8cb73a78be73b71a538aad560f2d1067602b7fe"],
};
const host = { darwin: process.arch === "arm64" ? "aarch64-apple-darwin" : "x86_64-apple-darwin", win32: "x86_64-pc-windows-msvc" }[process.platform];
const triple = process.argv[2] ?? host;
if (!BUILDS[triple]) throw new Error(`No pinned Restic build for ${triple}`);
const [file, sha] = BUILDS[triple];
const ext = triple.includes("windows") ? ".exe" : "";
const out = join(dirname(fileURLToPath(import.meta.url)), "..", "src-tauri", "binaries", `restic-${triple}${ext}`);
if (existsSync(out)) {
  console.log(out);
  process.exit(0);
}
const res = await fetch(`https://github.com/restic/restic/releases/download/v${VERSION}/restic_${VERSION}_${file}`);
if (!res.ok) throw new Error(`Download failed: ${res.status}`);
const bytes = Buffer.from(await res.arrayBuffer());
const got = createHash("sha256").update(bytes).digest("hex");
if (got !== sha) throw new Error(`Checksum mismatch for ${file}: expected ${sha}, got ${got}`);
const work = mkdtempSync(join(tmpdir(), "restic-"));
const archive = join(work, `restic.${file.split(".").pop()}`);
writeFileSync(archive, bytes);
if (file.endsWith(".bz2")) execFileSync("bunzip2", [archive]);
else execFileSync(process.platform === "win32" ? join(process.env.SystemRoot, "System32", "tar.exe") : "tar", ["-xf", archive, "-C", work]);
if (file.endsWith(".zip")) rmSync(archive);
mkdirSync(dirname(out), { recursive: true });
copyFileSync(join(work, readdirSync(work)[0]), `${out}.part`);
chmodSync(`${out}.part`, 0o755);
renameSync(`${out}.part`, out);
rmSync(work, { recursive: true, force: true });
console.log(out);
