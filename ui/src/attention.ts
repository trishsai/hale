// What needs the user's attention, worst first. Pure, so the order and wording can be tested.
import type { Overview, Place, Source } from "./types";
import { ago, files, num } from "./format";
import { issueOrder, issues } from "./words";

export type Act =
  | { do: "files"; filter: string; source?: number }
  | { do: "job"; cmd: "check" | "backup" | "drill"; place: number; full?: boolean; copies?: boolean }
  | { do: "add_copy"; source: number }
  | { do: "save_key" }
  | { do: "resume"; job: number };
export interface Item { id: string; tone: "bad" | "caution" | "quiet"; title: string; about?: string; label?: string; act?: Act }

const verified = (s: Source) => s.buckets.same_drive + s.buckets.one + s.buckets.many;

export function attention(o: Overview): Item[] {
  const out: Item[] = [];
  const add = (i: Item) => out.push(i);
  const busy = (place: number, kinds: string[]) => o.jobs.some((j) => j.place === place && kinds.includes(j.kind) && j.state !== "paused");

  for (const k of issueOrder) {
    const n = o.issues[k] ?? 0;
    if (n > 0) add({ id: k, tone: issues[k].tone, title: issues[k].title(n), about: issues[k].about, label: "Review", act: { do: "files", filter: `issue:${k}` } });
  }
  for (const j of o.failures) {
    const title = { check: "Check", backup: "Backup", drill: "Restore test", restore: "Restore", recover: "Restore" }[j.kind];
    add({ id: `fail${j.id}`, tone: "bad", title: `${title} of ${j.place_name} did not finish`, about: j.message ?? undefined, label: "Try again",
      act: j.kind === "restore" || j.kind === "recover" ? { do: "resume", job: j.id } : { do: "job", cmd: j.kind, place: j.place!, full: j.full } });
  }
  const places: [Place, Source][] = o.sources.flatMap((s) => [[s, s] as [Place, Source], ...s.copies.map((c) => [c, s] as [Place, Source])]);
  for (const [p, s] of places) {
    if (p.problem?.startsWith("mass_change")) {
      add({ id: `mass${p.id}`, tone: "bad", title: `${files(Number(p.problem.split(":")[1]))} in ${p.name} changed at once`,
        about: "That is unusual. Backups of this folder are on hold until you have looked, so earlier versions stay safe.", label: "Review", act: { do: "files", filter: "attention", source: s.id } });
    }
    if (p.problem === "repository") {
      add({ id: `repo${p.id}`, tone: "bad", title: `${p.name} has structural problems`, about: "Part of this backup may not be readable. Read everything back to see exactly which files are affected.",
        label: "Read everything", act: { do: "job", cmd: "check", place: p.id, full: true } });
    }
  }
  if (o.key_needs_saving) add({ id: "key", tone: "caution", title: "Save your recovery key", about: "If this computer is lost, your managed backups cannot be opened without it.", label: "Save key", act: { do: "save_key" } });

  for (const s of o.sources) {
    if (!s.last_check) {
      if (!busy(s.id, ["check"])) add({ id: `first${s.id}`, tone: "caution", title: `${s.name} has not been checked yet`, about: "The first check records what each file looks like today.", label: "Check now", act: { do: "job", cmd: "check", place: s.id, copies: true } });
      continue;
    }
    if (!s.copies.length) {
      add({ id: `nocopy${s.id}`, tone: "bad", title: `${s.name} has no backup`, about: `${files(s.files)} would be gone if that drive failed.`, label: "Add a copy", act: { do: "add_copy", source: s.id } });
      continue;
    }
    for (const c of s.copies) {
      if (c.role === "managed" && !c.last_backup) {
        if (!busy(c.id, ["backup"])) add({ id: `nobackup${c.id}`, tone: "caution", title: `${c.name} is still empty`, about: `Nothing from ${s.name} has been stored there yet.`, label: "Back up now", act: { do: "job", cmd: "backup", place: c.id } });
      } else if (c.role === "mirror" && !c.last_check) {
        if (!busy(c.id, ["check"])) add({ id: `nocheck${c.id}`, tone: "caution", title: `${c.name} has not been checked yet`, label: "Check now", act: { do: "job", cmd: "check", place: c.id } });
      } else if (!c.last_drill && !busy(c.id, ["drill"])) {
        add({ id: `nodrill${c.id}`, tone: "quiet", title: `Recovery from ${c.name} has never been tested`, label: "Test restore", act: { do: "job", cmd: "drill", place: c.id } });
      }
    }
    const started = s.copies.some((c) => c.last_check || c.last_backup);
    const b = s.buckets;
    const none = b.none;
    if (started && none > 0) add({ id: `none${s.id}`, tone: "bad", title: `${files(none)} in ${s.name} ${none === 1 ? "has" : "have"} no good copy`, label: "Show files", act: { do: "files", filter: "none", source: s.id } });
    if (b.outdated > 0) add({ id: `old${s.id}`, tone: "caution", title: `${files(b.outdated)} in ${s.name} only ${b.outdated === 1 ? "has" : "have"} an older version backed up`, label: "Show files", act: { do: "files", filter: "outdated", source: s.id } });
    if (b.same_drive > 0) {
      const unknown = !s.drive_known || s.copies.some((c) => !c.drive_known);
      add({ id: `same${s.id}`, tone: "caution", title: `${files(b.same_drive)} in ${s.name} ${b.same_drive === 1 ? "has" : "have"} no copy on a separate drive`,
        about: unknown ? "Backproof cannot tell whether the copies are on different hardware, so it does not count them as separate." : "The copies are good, but one drive failure would take the original and the copy together.",
        label: "Add a copy", act: { do: "add_copy", source: s.id } });
    }
    if (b.unverified > 0 && !s.copies.some((c) => busy(c.id, ["check"]))) {
      const c = s.copies.find((c) => c.connected && (c.verdicts?.unverified ?? 0) > 0);
      add({ id: `unv${s.id}`, tone: "quiet", title: `${files(b.unverified)} in ${s.name} ${b.unverified === 1 ? "is" : "are"} backed up but never read back`, about: "Reading them back proves the backup is good.",
        ...(c ? { label: "Verify now", act: { do: "job", cmd: "check", place: c.id, full: true } as Act } : {}) });
    }
    if (s.stale > 0) add({ id: `stale${s.id}`, tone: "quiet", title: `${files(s.stale)} in ${s.name} not checked in ${num(o.stale_days)} days`, label: "Read again", act: { do: "job", cmd: "check", place: s.id, full: true, copies: true } });
  }
  for (const d of o.drives) {
    if (!d.connected && o.now - d.last_seen > o.stale_days * 86_400_000) {
      add({ id: `away${d.id}`, tone: "quiet", title: `${driveLabel(d)} was last connected ${ago(d.last_seen, o.now)}`, about: "Connect it to confirm that what it holds is still good." });
    }
  }
  const rank = { bad: 0, caution: 1, quiet: 2 };
  return out.map((i, n) => [i, n] as const).sort((a, b) => rank[a[0].tone] - rank[b[0].tone] || a[1] - b[1]).map((x) => x[0]);
}

export const driveLabel = (d: { name: string; volumes: { label: string }[] }) => [...new Set(d.volumes.map((v) => v.label))].join(" + ") || d.name;
export const isVerified = verified;
