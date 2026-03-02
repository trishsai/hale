import { useEffect, useRef } from "preact/hooks";
import { Dialogs } from "./dialogs";
import { JobStrip } from "./jobs";
import { attention } from "./attention";
import { Drills } from "./screens/drills";
import { Files } from "./screens/files";
import { History } from "./screens/history";
import { Overview } from "./screens/overview";
import { Settings } from "./screens/settings";
import { Welcome } from "./screens/welcome";
import { dialog, dismiss, fileView, go, overview, screen, type Screen, showFiles, toasts } from "./store";
import { Icon, IconButton, type IconName, Logo } from "./ui";

const nav: [Screen, string, IconName][] = [
  ["overview", "Overview", "overview"],
  ["files", "Files", "files"],
  ["drills", "Restore tests", "drills"],
  ["history", "History", "history"],
  ["settings", "Settings", "settings"],
];

function Sidebar() {
  const o = overview.value;
  const problems = o ? attention(o).filter((i) => i.tone === "bad").length : 0;
  return (
    <aside class="side" data-tauri-drag-region>
      <div class="brand" data-tauri-drag-region><Logo /><span>Backproof</span></div>
      <nav aria-label="Main">
        {nav.map(([id, label, icon]) => (
          <button key={id} type="button" class="nav" title={label} aria-current={screen.value === id && (id !== "files" || fileView.value.source === null) ? "page" : undefined}
            onClick={() => (id === "files" ? showFiles("all") : go(id))}>
            <Icon name={icon} /><span class="nav-text">{label}</span>
            {id === "overview" && problems > 0 && <span class="badge" aria-label={`${problems} problems`}>{problems}</span>}
          </button>
        ))}
      </nav>
      {!!o?.sources.length && (
        <nav class="side-folders" aria-labelledby="protected-folders">
          <h2 id="protected-folders">Protected folders</h2>
          {o.sources.map((s) => (
            <button key={s.id} type="button" class="nav" title={s.path} aria-current={screen.value === "files" && fileView.value.source === s.id ? "page" : undefined} onClick={() => showFiles("all", s.id)}>
              <Icon name="folder" /><span class="nav-text">{s.name}</span>
            </button>
          ))}
          <button type="button" class="nav add" title="Protect a folder" onClick={() => (dialog.value = { kind: "add" })}>
            <Icon name="plus" /><span class="nav-text">Protect a folder</span>
          </button>
        </nav>
      )}
      <JobStrip />
    </aside>
  );
}

function Toasts() {
  return (
    <div class="toasts" role="region" aria-label="Messages">
      {toasts.value.map((t) => (
        <div key={t.id} class={`toast ${t.tone}`} role={t.tone === "bad" ? "alert" : "status"}>
          <p>{t.text}</p>
          {t.action && <button type="button" class="link" onClick={() => { t.action!.run(); dismiss(t.id); }}>{t.action.label}</button>}
          <IconButton icon="close" label="Dismiss" onClick={() => dismiss(t.id)} />
        </div>
      ))}
    </div>
  );
}

export function App() {
  const main = useRef<HTMLElement>(null);
  const o = overview.value;
  const at = screen.value;
  const empty = !!o && !o.sources.length;
  useEffect(() => { main.current?.scrollTo(0, 0); }, [at]);
  useEffect(() => {
    const keys = (e: KeyboardEvent) => {
      if (!(e.metaKey || e.ctrlKey) || e.altKey || dialog.value || !overview.value?.sources.length) return;
      const n = Number(e.key);
      if (n >= 1 && n <= nav.length) {
        e.preventDefault();
        go(nav[n - 1][0]);
      } else if (e.key === "f") {
        e.preventDefault();
        if (screen.value !== "files") showFiles("all");
        setTimeout(() => document.querySelector<HTMLInputElement>("#search")?.focus());
      }
    };
    addEventListener("keydown", keys);
    return () => removeEventListener("keydown", keys);
  }, []);
  if (!o) return <main class="boot" aria-busy="true" data-tauri-drag-region />;
  return (
    <>
      {empty ? (
        <main ref={main} class="solo">{at === "settings" ? <Settings /> : <Welcome />}</main>
      ) : (
        <div class="shell">
          <Sidebar />
          <main ref={main} class={`main main-${at}`} tabIndex={-1}>
            {at === "overview" && <Overview o={o} />}
            {at === "files" && <Files o={o} />}
            {at === "drills" && <Drills o={o} />}
            {at === "history" && <History />}
            {at === "settings" && <Settings />}
          </main>
        </div>
      )}
      <Dialogs />
      <Toasts />
    </>
  );
}
