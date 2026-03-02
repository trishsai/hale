import { describe, expect, it } from "vitest";
import { attention } from "./attention";
import { ago, bytes, split, timeLeft } from "./format";
import type { Overview, Place, Source } from "./types";
import { fileLabel } from "./words";

const place = (o: Partial<Place>): Place => ({ id: 1, role: "source", name: "Photos", path: "/p", volume: "V", drive: 1, drive_known: true, connected: true, last_check: 1, last_full: null, last_backup: null, last_drill: null, problem: null, verdicts: null, ...o });
const source = (o: Partial<Source>): Source => ({ ...place({}), files: 10, bytes: 1, buckets: { none: 0, outdated: 0, unverified: 0, same_drive: 0, one: 10, many: 0 }, issues: {}, stale: 0, unread: 0, tested: 0, extras: 0, copies: [], ...o });
const over = (o: Partial<Overview>): Overview => ({ files: 10, bytes: 1, buckets: {}, issues: {}, stale: 0, tested: 0, unread: 0, sources: [], drives: [], last_drill: null, last_backup: null, key_needs_saving: false, jobs: [], failures: [], live: null, stale_days: 45, now: Date.now(), ...o });
const copy = place({ id: 2, role: "managed", name: "Backup", drive: 2, last_backup: 1, last_drill: 1 });

describe("what needs attention", () => {
  it("is silent when all is well", () => {
    expect(attention(over({ sources: [source({ copies: [copy] })] }))).toEqual([]);
  });
  it("puts damage before advice", () => {
    const items = attention(over({ issues: { copy_missing: 2, copy_damaged: 1 }, key_needs_saving: true, sources: [source({ copies: [{ ...copy, last_drill: null }] })] }));
    expect(items.map((i) => i.tone)).toEqual(["bad", "caution", "caution", "quiet"]);
    expect(items[0].title).toBe("1 file has a damaged copy");
  });
  it("says plainly that a folder has no backup", () => {
    expect(attention(over({ sources: [source({ buckets: { none: 10, outdated: 0, unverified: 0, same_drive: 0, one: 0, many: 0 } })] }))[0].title).toBe("Photos has no backup");
  });
  it("never treats a copy on the same drive as enough", () => {
    const items = attention(over({ sources: [source({ buckets: { none: 0, outdated: 0, unverified: 0, same_drive: 10, one: 0, many: 0 }, copies: [{ ...copy, drive: 1 }] })] }));
    expect(items[0].title).toBe("10 files in Photos have no copy on a separate drive");
  });
});

describe("file labels", () => {
  const f = { origin: "source" as const, unread: false, issue: null, tested: null };
  it("keeps backed up, verified and restore tested apart", () => {
    expect(fileLabel({ ...f, bucket: "unverified" })).toMatchObject({ mark: "listed" });
    expect(fileLabel({ ...f, bucket: "one" })).toMatchObject({ mark: "verified", tone: "good" });
    expect(fileLabel({ ...f, bucket: "one", tested: 1 })).toMatchObject({ mark: "tested", text: "Restore tested" });
  });
  it("does not let a restore test hide that the copy shares the drive", () => {
    expect(fileLabel({ ...f, bucket: "same_drive", tested: 1 }).tone).toBe("caution");
  });
  it("shows a problem before any good news", () => {
    expect(fileLabel({ ...f, bucket: "many", tested: 1, issue: "copy_damaged" })).toMatchObject({ mark: "problem", tone: "bad" });
  });
});

describe("numbers", () => {
  it("formats sizes in decimal units", () => {
    expect([0, 1, 999, 1000, 1550, 999_950, 8e12].map(bytes)).toEqual(["0 bytes", "1 byte", "999 bytes", "1\u00a0KB", "1.6\u00a0KB", "1\u00a0MB", "8\u00a0TB"]);
  });
  it("keeps estimates vague", () => {
    expect([10, 90, 7200, 200000].map(timeLeft)).toEqual(["less than a minute left", "about 2 minutes left", "about 2 hours left", "about 2 days left"]);
  });
  it("counts days by the calendar", () => {
    const now = new Date(2026, 5, 10, 0, 30).getTime();
    expect(ago(now - 2 * 3_600_000, now)).toBe("yesterday");
    expect(ago(now - 1000, now)).toBe("just now");
  });
  it("splits paths", () => expect(split("a/b c/d.txt")).toEqual(["a/b c", "d.txt"]));
});
