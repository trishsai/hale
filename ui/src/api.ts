// The one place that knows how the interface reaches the engine.
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

declare const __BRIDGE__: boolean;
declare global {
  interface Window {
    /** Bridge mode only: a test supplies the folder a native dialog would have returned. */
    __pick?: (title: string) => string | null;
    __revealed?: string[];
  }
}

export async function call<T = unknown>(cmd: string, args: Record<string, unknown> = {}): Promise<T> {
  if (!__BRIDGE__) {
    return invoke<T>("api_call", { cmd, args }).catch((e) => {
      throw new Error(String(e));
    });
  }
  const r = await fetch(`/api/${cmd}`, { method: "POST", body: JSON.stringify(args) });
  const v = (await r.json()) as { ok?: T; error?: string };
  if (v.error !== undefined) throw new Error(v.error);
  return v.ok as T;
}

export async function onEvents(f: (name: string, payload: unknown) => void): Promise<void> {
  if (!__BRIDGE__) {
    for (const n of ["progress", "changed", "error"]) await listen(n, (e) => f(n, e.payload));
    return;
  }
  void (async () => {
    let next = 0;
    for (;;) {
      try {
        const v = await (await fetch(`/poll?${next}`)).json();
        next = v.next;
        for (const e of v.events) f(e.name, e.payload);
      } catch {
        await new Promise((r) => setTimeout(r, 1000));
      }
    }
  })();
}

export async function pickFolder(title: string): Promise<string | null> {
  return __BRIDGE__ ? (window.__pick?.(title) ?? null) : invoke("pick_folder", { title });
}

export async function reveal(path: string): Promise<void> {
  if (__BRIDGE__) (window.__revealed ??= []).push(path);
  else await invoke("reveal", { path }).catch((e) => { throw new Error(String(e)); });
}

export async function appInfo(): Promise<{ version: string; platform: string }> {
  return __BRIDGE__ ? { version: "development", platform: "macos" } : invoke("app_info");
}
