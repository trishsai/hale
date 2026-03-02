// Shared state. Screens read these signals; every change goes through the engine and comes
// back as a "changed" event, so what is shown is always what is recorded.
import { signal } from "@preact/signals";
import { appInfo, call, onEvents, reveal } from "./api";
import type { Act } from "./attention";
import type { Job, Live, Overview } from "./types";

export type Screen = "overview" | "files" | "drills" | "history" | "settings";
export type DialogState =
  | { kind: "add" }
  | { kind: "add_copy"; source: number }
  | { kind: "restore"; file: number; choice: string }
  | { kind: "restore_all"; source: number }
  | { kind: "open_backup" }
  | { kind: "key" }
  | { kind: "enter_key" }
  | { kind: "rename"; id: number; name: string }
  | { kind: "remove"; id: number };
export interface Toast { id: number; text: string; tone: "info" | "bad"; action?: { label: string; run: () => void } }

export const overview = signal<Overview | null>(null);
export const live = signal<Live | null>(null);
/** Counts up whenever recorded data changed, for screens that load their own data. */
export const revision = signal(0);
export const screen = signal<Screen>("overview");
export const fileView = signal<{ source: number | null; filter: string; query: string }>({ source: null, filter: "all", query: "" });
export const openFile = signal<number | null>(null);
export const openDrill = signal<number | null>(null);
export const dialog = signal<DialogState | null>(null);
export const toasts = signal<Toast[]>([]);
export const app = signal<{ version: string; platform: string }>({ version: "", platform: "" });

let toastId = 0;
export function dismiss(id: number) {
  toasts.value = toasts.value.filter((t) => t.id !== id);
}
export function toast(text: string, tone: Toast["tone"] = "info", action?: Toast["action"]) {
  const id = ++toastId;
  toasts.value = [...toasts.value.filter((t) => t.text !== text), { id, text, tone, action }].slice(-3);
  // Errors stay until dismissed; so does anything with a button to press.
  if (tone === "info") setTimeout(() => dismiss(id), action ? 12_000 : 5_000);
}
export const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

/** Runs a request and reports a failure. Returns undefined if it failed. */
export async function attempt<T>(cmd: string, args: Record<string, unknown> = {}): Promise<T | undefined> {
  try {
    return await call<T>(cmd, args);
  } catch (e) {
    toast(message(e), "bad");
    return undefined;
  }
}

/** Restores the user started from this window, so the result can be announced when it lands. */
const watched = new Set<number>();
export const watch = (job: number) => watched.add(job);

async function announce(active: Job[]) {
  const ended = [...watched].filter((id) => !active.some((j) => j.id === id));
  if (!ended.length) return;
  const recent = await call<Job[]>("jobs");
  for (const id of ended) {
    const j = recent.find((j) => j.id === id);
    if (!j) continue;
    watched.delete(id);
    if (j.state === "cancelled") continue;
    const target = j.result?.files?.length === 1 ? j.result.files[0] : j.result?.folder;
    toast(j.message ?? "Finished.", j.state === "failed" ? "bad" : "info", target ? { label: finder(), run: () => void show(target) } : undefined);
  }
}

let loading = false;
let again = false;
export async function refresh() {
  if (loading) {
    again = true;
    return;
  }
  loading = true;
  do {
    again = false;
    try {
      const o = await call<Overview>("overview");
      overview.value = o;
      live.value = o.jobs.some((j) => j.state === "running") ? o.live : null;
      revision.value++;
      await announce(o.jobs);
    } catch (e) {
      toast(message(e), "bad");
    }
  } while (again);
  loading = false;
}

export async function start() {
  app.value = await appInfo();
  document.documentElement.dataset.platform = app.value.platform;
  let timer = 0;
  await onEvents((name, payload) => {
    if (name === "progress") live.value = payload as Live;
    else if (name === "error") toast(String(payload), "bad");
    else {
      // Several changes often arrive together.
      clearTimeout(timer);
      timer = window.setTimeout(refresh, 40);
    }
  });
  await refresh();
}

export const finder = () => (app.value.platform === "windows" ? "Show in Explorer" : "Show in Finder");
export async function show(path: string) {
  try {
    await reveal(path);
  } catch (e) {
    toast(message(e), "bad");
  }
}
export async function locate(place: number, file?: number) {
  const p = await attempt<string>("locate", file === undefined ? { place } : { place, file });
  if (p) await show(p);
}

export function go(s: Screen) {
  screen.value = s;
}
export function showFiles(filter: string, source: number | null = null) {
  fileView.value = { source, filter, query: "" };
  openFile.value = null;
  screen.value = "files";
}
export function perform(a: Act) {
  switch (a.do) {
    case "files": return showFiles(a.filter, a.source ?? null);
    case "job": return void attempt(a.cmd, { place: a.place, full: a.full, copies: a.copies });
    case "resume": return void attempt("resume", { job: a.job });
    case "add_copy": dialog.value = { kind: "add_copy", source: a.source }; return;
    case "save_key": dialog.value = { kind: "key" };
  }
}
