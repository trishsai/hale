// Builds made-up files on two real drives, starts the real engine behind the real interface,
// and tidies up. Nothing here reads or writes anything it did not create itself.
//   BACKPROOF_E2E_DRIVE  a folder on a second physical drive (optional; without it every copy
//                        is on one drive and the separate-drive checks are skipped)
import { execFileSync, spawn } from "node:child_process";
import { cpSync, existsSync, mkdirSync, mkdtempSync, realpathSync, rmSync, utimesSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const sh = (c, a) => execFileSync(c, a, { stdio: ["ignore", "pipe", "pipe"] }).toString();

/** Repeatable pseudo-random bytes, so every run makes the same files. */
function noise(seed, n) {
  const b = Buffer.alloc(n);
  let x = seed * 2654435761 >>> 0 || 1;
  for (let i = 0; i < n; i++) {
    x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0;
    b[i] = x;
  }
  return b;
}
const DAY = 86_400_000;
export function put(file, data, age = 30) {
  mkdirSync(join(file, ".."), { recursive: true });
  writeFileSync(file, data);
  const t = new Date(Date.now() - age * DAY);
  utimesSync(file, t, t);
}

/** A small volume in an image file. It counts as part of the drive that stores the image. */
export function makeDrive(folder, name, mb = 220) {
  mkdirSync(folder, { recursive: true });
  const image = join(folder, `${name}.sparseimage`);
  rmSync(image, { force: true });
  sh("hdiutil", ["create", "-size", `${mb}m`, "-type", "SPARSE", "-fs", "HFS+", "-volname", name, "-quiet", image]);
  // macOS picks the mount point, so an existing volume with the same name is never touched.
  const d = {
    at: "",
    mount() { d.at = sh("hdiutil", ["attach", image, "-nobrowse"]).trim().split("\n").at(-1).split("\t").at(-1).trim(); },
    eject() { sh("hdiutil", ["detach", d.at, "-force", "-quiet"]); },
    remove() { try { d.eject(); } catch { /* already away */ } rmSync(image, { force: true }); },
  };
  d.mount();
  return d;
}

export function photos(root, n = 180) {
  const trips = ["2023 Lisbon", "2024 Garden", "2024 Mara’s wedding", "2025 Coast walk", "2026 Studio"];
  for (let i = 0; i < n; i++) {
    const trip = trips[i % trips.length];
    put(join(root, trip, `IMG_${String(4021 + i * 3)}.${i % 9 === 0 ? "mov" : i % 4 === 0 ? "dng" : "jpg"}`), noise(i + 1, 6_000 + (i * 7919) % 90_000), 900 - i * 4);
  }
  put(join(root, "Scans", "Großmutter 1962 – Küche.tiff"), noise(900, 240_000), 700);
  put(join(root, "Scans", "手紙 (front).tiff"), noise(901, 200_000), 690);
}
export function papers(root) {
  const names = ["Lease 2024.pdf", "Tax return 2024.pdf", "Tax return 2025.pdf", "Invoice 0191.pdf", "Invoice 0192.pdf", "Notes/reading list.md", "Notes/ideas.md", "Thesis/chapter 1.docx", "Thesis/chapter 2.docx", "Thesis/figures/fig-1.svg", "Thesis/figures/fig-2.svg", "Letters/landlord.txt"];
  names.forEach((n, i) => put(join(root, n), noise(500 + i, 3_000 + i * 2_113), 400 - i * 20));
}

export async function serve({ data, restic, dist, bin, port }) {
  const p = spawn(bin, [data, restic, dist, String(port)], { stdio: ["ignore", "pipe", "inherit"] });
  await new Promise((ok, no) => { p.stdout.once("data", ok); p.once("exit", () => no(new Error("the bridge did not start"))); });
  const url = `http://127.0.0.1:${port}`;
  const api = async (cmd, args = {}) => {
    const v = await (await fetch(`${url}/api/${cmd}`, { method: "POST", body: JSON.stringify(args) })).json();
    if (v.error !== undefined) throw new Error(`${cmd}: ${v.error}`);
    return v.ok;
  };
  const idle = async () => {
    for (let i = 0; i < 600; i++) {
      if (!(await api("overview")).jobs.some((j) => j.state === "running" || j.state === "queued")) return;
      await new Promise((r) => setTimeout(r, 100));
    }
    throw new Error("work did not finish");
  };
  // Work must not wait for a charger while testing.
  await api("save_settings", { ...(await api("settings")), run_on_battery: true });
  return { url, api, idle, stop: () => new Promise((r) => { p.once("exit", r); p.kill(); }) };
}

export function world() {
  const base = realpathSync(mkdtempSync(join(tmpdir(), "backproof-e2e-")));
  const second = process.env.BACKPROOF_E2E_DRIVE;
  const drives = [];
  return {
    base, separate: !!second,
    drive(name) {
      const d = makeDrive(second ? join(second, `run-${process.pid}`) : join(base, "images"), name);
      drives.push(d);
      return d;
    },
    clean() {
      drives.forEach((d) => d.remove());
      if (second) rmSync(join(second, `run-${process.pid}`), { recursive: true, force: true });
      if (existsSync(base)) { sh("chmod", ["-R", "u+rwX", base]); rmSync(base, { recursive: true, force: true }); }
    },
    copy: (a, b) => cpSync(a, b, { recursive: true, preserveTimestamps: true }),
  };
}
