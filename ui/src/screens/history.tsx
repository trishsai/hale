import { useEffect, useState } from "preact/hooks";
import { call, pickFolder } from "../api";
import { day, time } from "../format";
import { attempt, finder, message, openFile, revision, screen, show, toast } from "../store";
import type { HistoryEvent } from "../types";
import { Button, Empty, Icon, Mark } from "../ui";

const plain = (k: string) => {
  const t = k.replaceAll("_", " ").replace("blake3", "BLAKE3").replace("mtime ns", "modified (ns)");
  return t[0].toUpperCase() + t.slice(1);
};
const useful = (v: unknown) => !(v === null || v === 0 || v === "" || (Array.isArray(v) && !v.length));
/** The raw evidence behind an entry, as labelled values. */
export function Evidence({ v }: { v: unknown }) {
  if (Array.isArray(v)) return <ul>{v.slice(0, 50).map((x, i) => <li key={i}><Evidence v={x} /></li>)}{v.length > 50 && <li>and {v.length - 50} more, in the exported report</li>}</ul>;
  if (v && typeof v === "object") return <dl>{Object.entries(v).filter(([, x]) => useful(x)).map(([k, x]) => [<dt key={k}>{plain(k)}</dt>, <dd key={`${k}v`}><Evidence v={x} /></dd>])}</dl>;
  return <>{String(v)}</>;
}

/** Good news gets the mark for exactly what it proved, and nothing more. */
function EventMark({ e }: { e: HistoryEvent }) {
  if (e.level === "problem" || e.level === "caution") return <Mark kind={e.level} size={16} />;
  const kind = e.level === "good" && ({ drill_done: "tested", check_done: "verified", backup_done: "listed" } as const)[e.kind];
  return kind ? <Mark kind={kind} size={16} /> : <i />;
}

export async function exportReport() {
  const dest = await pickFolder("Choose where to save the report");
  if (!dest) return;
  const made = await attempt<string>("export_report", { dest });
  if (made) toast("Report saved.", "info", { label: finder(), run: () => void show(made) });
}

export function History() {
  const [rows, setRows] = useState<HistoryEvent[] | null>(null);
  const [problems, setProblems] = useState(false);
  const [more, setMore] = useState(false);
  const rev = revision.value;
  const get = (before?: number) => call<HistoryEvent[]>("events", { before, level: problems ? "problems" : undefined });
  useEffect(() => {
    let live = true;
    get().then((v) => {
      if (!live) return;
      setRows((old) => (old && v.length === 100 && old.length > 100 ? [...v, ...old.filter((o) => o.id < v[99].id)] : v));
      setMore(v.length === 100);
    }, (e) => toast(message(e), "bad"));
    return () => { live = false; };
  }, [rev, problems]);
  const older = async () => {
    const v = await get(rows!.at(-1)!.id).catch(() => []);
    setRows([...rows!, ...v]);
    setMore(v.length === 100);
  };
  const days = new Map<string, HistoryEvent[]>();
  for (const e of rows ?? []) {
    const d = day(e.ts);
    days.set(d, [...(days.get(d) ?? []), e]);
  }
  return (
    <div class="page">
      <header class="with-actions" data-tauri-drag-region>
        <div><h1>History</h1><p class="lead">Everything Backproof did and found, in the order it happened.</p></div>
        <div class="actions">
          <label class="check"><input type="checkbox" checked={problems} onChange={(e) => { setRows(null); setProblems(e.currentTarget.checked); }} />Problems only</label>
          <Button onClick={exportReport}>Export report…</Button>
        </div>
      </header>
      {rows?.length === 0 && <Empty title={problems ? "No problems on record" : "Nothing has happened yet"}>{problems ? undefined : "Checks, backups, restore tests and decisions will be listed here."}</Empty>}
      {[...days].map(([d, list]) => (
        <section key={d} class="day">
          <h2>{d}</h2>
          <ol>
            {list.map((e) => (
              <li key={e.id} class="event">
                <time dateTime={new Date(e.ts).toISOString()}>{time(e.ts)}</time>
                <span class="event-mark"><EventMark e={e} /></span>
                <div>
                  {e.detail || e.file ? (
                    <details>
                      <summary><p>{e.level === "problem" && <span class="sr">Problem: </span>}{e.message}</p><Icon name="chevron" size={14} /></summary>
                      <div class="evidence">
                        {e.file && <Button look="quiet" onClick={() => { openFile.value = e.file; screen.value = "files"; }}>Open this file</Button>}
                        {e.detail && <Evidence v={e.detail} />}
                      </div>
                    </details>
                  ) : <p>{e.message}</p>}
                </div>
              </li>
            ))}
          </ol>
        </section>
      ))}
      {more && <Button onClick={older}>Show older entries</Button>}
    </div>
  );
}
