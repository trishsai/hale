// Every status the engine can report, in the words the interface uses for it.
import type { Bucket, FileRow, Issue, Verdict } from "./types";
import { files, num } from "./format";

export type Tone = "good" | "caution" | "bad" | "quiet";
export type MarkKind = "empty" | "listed" | "verified" | "tested" | "caution" | "problem";
export interface Label { text: string; mark: MarkKind; tone: Tone; about: string }

export const buckets: Record<Bucket, Label> = {
  none: { text: "No backup", mark: "empty", tone: "bad", about: "No other copy of this file is known to hold its current contents." },
  outdated: { text: "Older version only", mark: "empty", tone: "caution", about: "A backup holds an earlier version of this file, but not the current one." },
  unverified: { text: "Backed up, not verified", mark: "listed", tone: "quiet", about: "A backup lists this file. Its contents have not been read back to prove it." },
  same_drive: { text: "Verified, same drive only", mark: "verified", tone: "caution", about: "The copy is good, but it would fail together with the original." },
  one: { text: "Verified on another drive", mark: "verified", tone: "good", about: "A copy on a different physical drive was read and matches exactly." },
  many: { text: "Verified on 2 or more drives", mark: "verified", tone: "good", about: "Copies on at least two other physical drives were read and match exactly." },
};

interface IssueText { text: string; tone: "caution" | "bad"; about: string; title: (n: number) => string }
const n1 = (n: number, one: string, many: string) => (n === 1 ? one : many);
export const issues: Record<Issue, IssueText> = {
  copy_damaged: {
    text: "Damaged copy", tone: "bad", title: (n) => `${files(n)} ${n1(n, "has", "have")} a damaged copy`,
    about: "The contents of a copy changed while its date and size stayed the same. Normal saving never does that.",
  },
  original_unexplained: {
    text: "Unexplained change", tone: "bad", title: (n) => `${n1(n, "1 original", `${num(n)} originals`)} changed without a new date`,
    about: "The contents changed but the modification date did not. This can be silent damage. The change was not accepted or backed up.",
  },
  original_unreadable: {
    text: "Original unreadable", tone: "bad", title: (n) => `${n1(n, "1 original", `${num(n)} originals`)} could not be read`,
    about: "The drive or the system refused to return this file’s contents.",
  },
  copy_unreadable: {
    text: "Copy unreadable", tone: "bad", title: (n) => `${n1(n, "1 copy", `Copies of ${files(n)}`)} could not be read`,
    about: "A copy is there, but its contents could not be read.",
  },
  original_missing: {
    text: "Original missing", tone: "caution", title: (n) => `${n1(n, "1 original is", `${num(n)} originals are`)} missing`,
    about: "The file is no longer in its folder. If you deleted it on purpose, say so. If not, restore it from a copy.",
  },
  original_emptied: {
    text: "Now empty", tone: "caution", title: (n) => `${files(n)} ${n1(n, "is", "are")} suddenly empty`,
    about: "This file had contents and now has none. The change was not accepted or backed up.",
  },
  original_older: {
    text: "Older date than before", tone: "caution", title: (n) => `${files(n)} went back to an older date`,
    about: "The file was replaced by one with an earlier modification date. The change was not accepted until you review it.",
  },
  undetermined: {
    text: "Copies disagree", tone: "caution", title: (n) => `${files(n)} ${n1(n, "differs from its copy", "differ from their copies")}`,
    about: "The original and a copy are different, and no earlier record shows which one is right. Open both and compare.",
  },
  copy_diverged: {
    text: "Copy was edited", tone: "caution", title: (n) => `${n1(n, "1 copy was", `Copies of ${files(n)} were`)} changed separately`,
    about: "A copy that used to match was changed on its own. It may hold newer work, or a mistake.",
  },
  copy_missing: {
    text: "Copy gone", tone: "caution", title: (n) => `${n1(n, "1 copy has", `Copies of ${files(n)} have`)} disappeared`,
    about: "A copy that existed before is no longer there.",
  },
  original_cloud_only: {
    text: "Only in the cloud", tone: "caution", title: (n) => `${files(n)} ${n1(n, "is", "are")} not stored on this computer`,
    about: "Only a placeholder is on this drive. Backproof does not download files, so it cannot check this one.",
  },
  original_changing: {
    text: "In use during check", tone: "caution", title: (n) => `${files(n)} ${n1(n, "was", "were")} changing during the last check`,
    about: "The file kept changing while it was read. It will be checked again next time.",
  },
};
/** Worst first. */
export const issueOrder = Object.keys(issues) as Issue[];

export const verdicts: Record<Verdict, Label> = {
  match: { text: "Matches", mark: "verified", tone: "good", about: "Its contents were read and are identical to the recorded version." },
  unverified: { text: "Not read yet", mark: "listed", tone: "quiet", about: "It is listed, but its contents have not been read back." },
  outdated: { text: "Older version", mark: "listed", tone: "caution", about: "It matches an earlier version of the file, not the current one." },
  damaged: { text: "Probably damaged", mark: "problem", tone: "bad", about: issues.copy_damaged.about },
  diverged: { text: "Changed separately", mark: "caution", tone: "caution", about: issues.copy_diverged.about },
  undetermined: { text: "Cannot tell which is right", mark: "caution", tone: "caution", about: issues.undetermined.about },
  set_aside: { text: "Different, original chosen", mark: "empty", tone: "quiet", about: "You reviewed this difference and kept the original. The copy was left alone." },
  missing: { text: "Gone", mark: "empty", tone: "caution", about: issues.copy_missing.about },
  unreadable: { text: "Could not be read", mark: "problem", tone: "bad", about: issues.copy_unreadable.about },
  changing: { text: "In use during check", mark: "caution", tone: "caution", about: issues.original_changing.about },
};

/** One label for a file: trouble first, then the strongest evidence it has. */
export function fileLabel(f: Pick<FileRow, "bucket" | "issue" | "tested" | "origin" | "unread">): Label {
  if (f.origin === "copy_only") return { text: "Only in a copy", mark: "listed", tone: "quiet", about: "This file is in a copy but not in the original folder. It may have been deleted, or added to the copy directly." };
  if (f.issue) {
    const i = issues[f.issue];
    return { text: i.text, mark: i.tone === "bad" ? "problem" : "caution", tone: i.tone, about: i.about };
  }
  if (f.unread) return { text: "Not read yet", mark: "empty", tone: "quiet", about: "This file has been found, but its contents have not been read yet." };
  const b = buckets[f.bucket];
  if (f.tested && (f.bucket === "one" || f.bucket === "many")) return { ...b, text: "Restore tested", mark: "tested", about: "This file was restored from a copy on another drive and came back identical." };
  return b;
}

export const reasons: Record<string, string> = {
  first_seen: "First recorded", edited: "Edited", accepted: "Accepted by you", restored: "Restored",
};
export const why: Record<string, string> = {
  "recently changed": "Recently changed", "older version": "Older version", "waited longest": "Waited longest for a test",
};
export const phases: Record<string, string> = {
  preparing: "Getting ready", listing: "Listing files", reading: "Reading", comparing: "Comparing", storing: "Storing",
  recording: "Recording", restoring: "Restoring", checking: "Checking",
};
