// Drives the real interface against the real engine, Restic included. All files are made up here.
import { AxeBuilder } from "@axe-core/playwright";
import { expect, test } from "@playwright/test";
import { appendFileSync, existsSync, mkdirSync, readdirSync, readFileSync, rmSync, statSync, utimesSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { papers, photos, put, serve, world } from "./fixture.mjs";

const root = new URL("../..", import.meta.url).pathname;
const triple = { darwin: { arm64: "aarch64-apple-darwin", x64: "x86_64-apple-darwin" } }[process.platform]?.[process.arch];
test.skip(!triple, "test drives are disk images, which need macOS");
test.describe.configure({ mode: "serial" });

let w, s, page, P, D, usb, out;
const errors = [];
const nav = (name) => page.getByRole("navigation", { name: "Main" }).getByRole("button", { name }).click();
const pick = (folder) => page.evaluate((f) => { window.__pick = () => f; }, folder);
const dialog = () => page.getByRole("dialog");
const accessible = async () => {
  // Colours are judged once everything has finished fading in.
  await page.evaluate(() => new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r))).then(() => Promise.allSettled(document.getAnimations().filter((a) => a.effect.getComputedTiming().endTime !== Infinity).map((a) => a.finished))));
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes[0].target}`)).toEqual([]);
};

test.beforeAll(async ({ browser }) => {
  w = world();
  P = join(w.base, "Photos"); D = join(w.base, "Documents"); out = join(w.base, "Recovered");
  photos(P, 60); papers(D); mkdirSync(out);
  usb = w.drive("Field Backup");
  w.copy(P, join(usb.at, "Photos"));
  s = await serve({ data: join(w.base, "app"), restic: join(root, `src-tauri/binaries/restic-${triple}`), dist: join(root, "ui/dist-bridge"), bin: process.env.BRIDGE ?? join(root, "target/debug/dev-bridge"), port: 4787 });
  // Scheduled work would start whenever it liked; these tests start everything themselves.
  await s.api("save_settings", { ...(await s.api("settings")), quick_days: 0, full_days: 0, drill_days: 0, backup_days: 0 });
  page = await (await browser.newContext({ viewport: { width: 1120, height: 780 } })).newPage();
  page.on("pageerror", (e) => errors.push(e.message));
  page.on("console", (m) => m.type() === "error" && errors.push(m.text()));
  await page.goto(s.url);
});
test.afterAll(async () => {
  await page?.close();
  await s?.stop();
  w?.clean();
});

test("first launch explains the three kinds of evidence", async () => {
  for (const t of ["Backed up", "Verified", "Restore tested"]) await expect(page.getByText(t, { exact: true })).toBeVisible();
  await accessible();
});

test("protecting a folder with a copy that already exists", async () => {
  await pick(P);
  await page.getByRole("button", { name: "Choose a folder to protect" }).click();
  await dialog().getByRole("button", { name: "Choose folder…" }).click();
  await dialog().getByRole("button", { name: "Continue" }).click();
  await dialog().getByText("Check a copy I already have").click();
  await pick(join(usb.at, "Photos"));
  await dialog().getByRole("button", { name: "Choose folder…" }).click();
  await accessible();
  await dialog().getByRole("button", { name: "Use this copy" }).click();
  await dialog().getByRole("button", { name: "Start checking and copying" }).click();
  await expect(dialog()).toBeHidden();
  await s.idle();
  if (w.separate) await expect(page.getByRole("heading", { level: 1 })).toHaveText("If Macintosh HD failed today, you could get back all 62 files.");
  else await expect(page.getByText("Same physical drive")).toBeVisible();
});

test("making a managed backup, then saving its key", async () => {
  await pick(D);
  await page.getByRole("button", { name: "Protect another folder" }).click();
  await dialog().getByRole("button", { name: "Choose folder…" }).click();
  await dialog().getByRole("button", { name: "Continue" }).click();
  await pick(usb.at);
  await dialog().getByRole("button", { name: "Choose where…" }).click();
  await dialog().getByRole("button", { name: "Create backup here" }).click();
  await dialog().getByRole("button", { name: "Start checking and copying" }).click();
  await expect(dialog().getByRole("heading", { name: "Save your recovery key" })).toBeVisible();
  await expect(dialog().getByRole("status", { name: "Recovery key" })).toHaveText(/^[0-9A-Z]{40}$/);
  await expect(dialog().getByRole("button", { name: "Done" })).toBeDisabled();
  await pick(out);
  await dialog().getByRole("button", { name: "Save a recovery sheet…" }).click();
  await dialog().getByRole("button", { name: "Done" }).click();
  await expect(dialog()).toBeHidden();
  expect(readdirSync(out).some((f) => /recovery/i.test(f))).toBe(true);
  await s.idle();
  // A new backup is only listed until something reads it back.
  const docs = page.locator(".folder", { hasText: "Documents" });
  await expect(docs.getByRole("button", { name: "Backed up 12 of 12 files" })).toBeVisible();
  await expect(docs.getByRole("button", { name: "Verified 0 of 12 files" })).toBeVisible();
  await expect(docs.getByRole("button", { name: "Restore tested 0 of 12 files" })).toBeVisible();
});

test("a restore test from the first screen", async () => {
  await nav("Restore tests");
  await page.getByRole("button", { name: /^Test now: Documents backup/ }).click();
  await expect(page.getByText("12 of 12 files came back identical")).toBeVisible();
  await page.locator(".test-head").first().click();
  await expect(page.getByRole("cell", { name: /Identical/ })).toHaveCount(12);
  await expect(page.getByText("The temporary files were deleted afterwards.")).toBeVisible();
  await accessible();
  await nav("Overview");
  await expect(page.getByText("All 12 files tried came back identical")).toBeVisible();
  await expect(page.locator(".folder", { hasText: "Documents" }).getByRole("button", { name: "Restore tested 12 of 12 files" })).toBeVisible();
});

test("a silently damaged copy is found, explained and never recommended", async () => {
  const f = join(usb.at, "Photos/2023 Lisbon/IMG_4021.mov"), t = statSync(f), b = readFileSync(f);
  b[2000] ^= 0xff; writeFileSync(f, b); utimesSync(f, t.atime, t.mtime);
  await page.getByRole("button", { name: "More for Photos on Field Backup" }).click();
  // The menu opens next to its button, however far the page is scrolled.
  const [button, menu] = [await page.getByRole("button", { name: "More for Photos on Field Backup" }).boundingBox(), await page.getByRole("menu").boundingBox()];
  expect(Math.min(Math.abs(menu.y - button.y - button.height), Math.abs(menu.y + menu.height - button.y))).toBeLessThan(12);
  await page.getByRole("menuitem", { name: "Read every file again" }).click();
  await expect(page.getByRole("heading", { name: "1 file has a damaged copy" })).toBeVisible();
  await page.getByRole("button", { name: "Review: 1 file has a damaged copy" }).click();
  await page.getByRole("option", { name: /IMG_4021\.mov/ }).click();
  await expect(page.getByRole("tab", { name: /Probably damaged/ })).toBeVisible();
  await expect(page.locator(".restore-from")).toContainText("Failed its last check");
  await expect(page.locator(".restore-from")).not.toContainText("Best evidence");
  await accessible();
});

test("a missing original is brought back from its copy", async () => {
  const lost = join(P, "2024 Garden/IMG_4024.jpg"), before = readFileSync(lost);
  rmSync(lost);
  await nav("Overview");
  await page.locator(".copy", { hasText: "Original on" }).first().getByRole("button", { name: "Check now" }).click();
  await page.getByRole("button", { name: /^Review: 1 original is missing/ }).click();
  await page.getByRole("option", { name: /IMG_4024\.jpg/ }).click();
  await page.locator(".restore-from li", { hasText: "Best evidence" }).getByRole("button").click();
  await pick(out);
  await dialog().getByRole("button", { name: "Choose folder…" }).click();
  await expect(dialog().getByText("The file will be saved as")).toBeVisible();
  await accessible();
  await dialog().getByRole("button", { name: "Restore a copy here" }).click();
  await expect(page.locator(".toast", { hasText: /^Restored/ })).toBeVisible();
  expect(readFileSync(join(out, "IMG_4024.jpg")).equals(before)).toBe(true);
  expect(existsSync(lost)).toBe(false);
  // Restoring again never replaces what is there.
  await page.locator(".restore-from li", { hasText: "Best evidence" }).getByRole("button").click();
  await dialog().getByRole("button", { name: "Choose folder…" }).click();
  await expect(dialog().getByText("this one gets a new name")).toBeVisible();
  await dialog().getByRole("button", { name: "Cancel" }).click();
  await page.getByRole("button", { name: "I deleted it on purpose" }).click();
  await expect(page.getByText("Nothing here needs attention")).toBeVisible();
});

test("an edit makes the backup outdated until the next backup", async () => {
  appendFileSync(join(D, "Notes/ideas.md"), "one more idea");
  put(join(D, "Notes/日本 plan #2.md"), "# Plan", 0);
  await nav("Overview");
  const docs = page.locator(".folder", { hasText: "Documents" });
  await docs.getByRole("button", { name: "Check now" }).click();
  await expect(docs.getByRole("button", { name: "Verified 11 of 13 files" })).toBeVisible();
  await docs.getByRole("button", { name: "Back up now" }).click();
  await expect(docs.getByRole("button", { name: "Backed up 13 of 13 files" })).toBeVisible();
  await nav("Files");
  await page.getByLabel("Search files by name or folder").fill("ideas");
  await page.getByRole("option", { name: /ideas\.md/ }).click();
  await expect(page.locator(".restore-from")).toContainText("Earlier version");
});

test("recovering a backup with only its folder and key", async () => {
  await nav("Settings");
  await page.getByRole("button", { name: "Recover from an existing backup…" }).click();
  await pick(join(usb.at, "Hale - Documents"));
  await dialog().getByRole("button", { name: "Choose folder…" }).click();
  await dialog().getByLabel("Recovery key").fill("AAAAA-AAAAA-AAAAA-AAAAA-AAAAA-AAAAA-AAAAA-AAAAA");
  await dialog().getByRole("button", { name: "Open backup" }).click();
  await expect(dialog().getByRole("alert")).toBeVisible();
  const sheet = readFileSync(join(out, readdirSync(out).find((f) => /recovery/i.test(f))), "utf8");
  await dialog().getByLabel("Recovery key").fill(sheet.match(/([0-9A-Z]{5}-){7}[0-9A-Z]{5}/)[0].toLowerCase());
  await dialog().getByRole("button", { name: "Open backup" }).click();
  await expect(dialog().getByLabel("State of the folder on").getByRole("option")).toHaveCount(2);
  await pick(out);
  await dialog().getByRole("button", { name: "Choose folder…" }).click();
  await dialog().getByRole("button", { name: "Recover files" }).click();
  await s.idle();
  const made = readdirSync(out, { recursive: true }).map(String);
  const found = made.find((f) => f.normalize("NFC").endsWith("Notes/日本 plan #2.md"));
  expect(readFileSync(join(out, found), "utf8")).toBe("# Plan");
});

test("unplugging the drive changes what is offered, not what is known", async () => {
  await nav("Overview");
  await usb.eject();
  const copy = page.locator(".copy", { hasText: "Photos on Field Backup" });
  await expect(copy.getByText("Not connected")).toBeVisible();
  await expect(copy.getByRole("button", { name: "Check now" })).toBeDisabled();
  await expect(copy).toContainText("identical");
  usb.mount();
  await expect(copy.getByText("Not connected")).toBeHidden();
});

test("works from the keyboard", async () => {
  // Keys pressed before the list has loaded still count.
  await page.route("**/api/files", async (r) => { await new Promise((ok) => setTimeout(ok, 700)); await r.continue(); });
  await page.keyboard.press("ControlOrMeta+f");
  await expect(page.getByLabel("Search files by name or folder")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await expect(page.locator(".detail h2")).toBeVisible();
  await page.unroute("**/api/files");
  await page.keyboard.press("Escape");
  await expect(page.locator(".detail")).toBeHidden();
  await page.keyboard.press("ControlOrMeta+1");
  await expect(page.locator(".question")).toBeVisible();
  if (w.separate) {
    await page.getByRole("radio").first().focus();
    const before = await page.getByRole("heading", { level: 1 }).textContent();
    await page.keyboard.press("ArrowRight");
    await expect(page.getByRole("heading", { level: 1 })).not.toHaveText(before);
  }
  // A dialog takes focus, Escape closes it, and focus goes back to where it was.
  const add = page.getByRole("button", { name: "Protect another folder" });
  await add.focus();
  await page.keyboard.press("Enter");
  await expect(dialog()).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog()).toBeHidden();
  await expect(add).toBeFocused();
  // So does a menu.
  const more = page.getByRole("button", { name: "More for Photos on Field Backup" });
  await more.focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("menuitem").first()).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(more).toBeFocused();
});

test("fits a small window, dark and light, and moves less when asked", async () => {
  await page.setViewportSize({ width: 640, height: 520 });
  await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  for (const name of ["Overview", "Files", "Restore tests", "History", "Settings"]) {
    await nav(name);
    expect(await page.evaluate(() => document.querySelector("main").scrollWidth <= document.querySelector("main").clientWidth), name).toBe(true);
    await accessible();
  }
  await nav("Overview");
  expect(await page.locator(".drive").first().evaluate((e) => getComputedStyle(e).transitionProperty === "none" || getComputedStyle(e).transitionDuration === "0s")).toBe(true);
  await page.emulateMedia({ colorScheme: "light", reducedMotion: "no-preference" });
  await page.setViewportSize({ width: 1120, height: 780 });
});

test("the report and history can be read elsewhere", async () => {
  await nav("History");
  await page.getByLabel("Problems only").check();
  await expect(page.getByText(/It is probably damaged/)).toBeVisible();
  await pick(out);
  await page.getByRole("button", { name: "Export report…" }).click();
  await expect(page.getByText("Report saved.")).toBeVisible();
  const files = readdirSync(out, { recursive: true }).map(String);
  for (const want of [/\.html$/, /\.csv$/, /\.b3$|blake3/i]) expect(files.some((f) => want.test(f)), String(want)).toBe(true);
});

test("no script errors happened along the way", () => expect(errors).toEqual([]));
