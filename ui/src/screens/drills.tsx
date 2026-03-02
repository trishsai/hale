import { useEffect, useState } from "preact/hooks";
import { call } from "../api";
import { ago, bytes, count, dateTime, files, num } from "../format";
import { attempt, message, openDrill, openFile, revision, screen, fileView, toast } from "../store";
import type { Drill, DrillFile, Overview } from "../types";
import { Button, Empty, Hash, Icon, Mark, Reveal } from "../ui";
import { why } from "../words";

export function Drills({ o }: { o: Overview }) {
  const [list, setList] = useState<Drill[] | null>(null);
  const rev = revision.value;
  useEffect(() => { call<Drill[]>("drills").then(setList, (e) => toast(message(e), "bad")); }, [rev]);
  const copies = o.sources.flatMap((s) => s.copies.map((c) => ({ c, s })));
  return (
    <div class="page">
      <header data-tauri-drag-region>
        <h1>Restore tests</h1>
        <p class="lead">Backproof brings a mix of recently changed, older and long-untested files back from a copy into a temporary folder, compares each one with its record, and deletes the temporary files.</p>
      </header>
      {copies.length > 0 && (
        <section aria-labelledby="test-now">
          <h2 id="test-now">Your copies</h2>
          <ul class="rows">
            {copies.map(({ c, s }) => {
              const running = o.jobs.some((j) => j.kind === "drill" && j.place === c.id);
              const ready = c.connected && (c.last_backup || c.last_check);
              return (
                <li key={c.id}>
                  <Mark kind={c.last_drill ? "tested" : "empty"} />
                  <div><strong>{c.name}</strong><span class="dim">Copy of {s.name}, {c.last_drill ? `tested ${ago(c.last_drill)}` : "never tested"}{!c.connected && ", not connected"}</span></div>
                  <Button disabled={!ready || running} onClick={() => attempt("drill", { place: c.id })} aria-label={`${running ? "In line" : "Test now"}: ${c.name}`}>{running ? "In line" : "Test now"}</Button>
                </li>
              );
            })}
          </ul>
        </section>
      )}
      <section aria-labelledby="past">
        <h2 id="past">Past tests</h2>
        {list?.length === 0 && <Empty title="No restore test yet">A test takes a few files out of a copy and proves they come back intact. {copies.length ? "Start one above." : "Add a copy of a folder first."}</Empty>}
        <ul class="tests">{list?.map((d) => <Test key={d.id} d={d} />)}</ul>
      </section>
    </div>
  );
}

function Test({ d }: { d: Drill }) {
  const open = openDrill.value === d.id;
  const [rows, setRows] = useState<DrillFile[] | null>(null);
  useEffect(() => {
    if (open && !rows) call<Drill & { files: DrillFile[] }>("drill_detail", { id: d.id }).then((v) => setRows(v.files), (e) => toast(message(e), "bad"));
  }, [open]);
  const n = d.passed + d.failed + d.inconclusive;
  const seconds = d.finished ? Math.max(1, Math.round((d.finished - d.started) / 1000)) : null;
  return (
    <li class="test">
      <button type="button" class="test-head" aria-expanded={open} aria-controls={`t${d.id}`} onClick={() => (openDrill.value = open ? null : d.id)}>
        <span class="twist" data-open={open}><Icon name="chevron" size={14} /></span>
        <Mark kind={d.failed ? "problem" : d.inconclusive || d.state !== "done" ? "caution" : "tested"} size={20} />
        <span class="test-what">
          <strong>{d.state !== "done" ? "Interrupted" : d.failed ? `${num(d.failed)} of ${files(n)} failed` : `${num(d.passed)} of ${files(n)} came back identical`}</strong>
          <span class="dim">{d.place_name}</span>
        </span>
        <time dateTime={new Date(d.started).toISOString()}>{dateTime(d.started)}</time>
      </button>
      <Reveal open={open} id={`t${d.id}`}>
        <div class="test-body">
          <p class="dim">
            Tried {files(n)}, {bytes(d.bytes)}{seconds && `, in ${count(seconds, "second")}`}, {n < d.eligible ? <>out of {count(d.eligible, "stored version")}. The rest were not tested this time.</> : "which is every version stored there."}
            {d.too_large > 0 && ` ${count(d.too_large, "version")} exceeded the size limit for tests.`} {d.cleaned ? "The temporary files were deleted afterwards." : "Some temporary files could not be deleted yet; Backproof will try again."}
          </p>
          {rows && (
            <table>
              <thead><tr><th scope="col">File</th><th scope="col">Why it was picked</th><th scope="col">Result</th></tr></thead>
              <tbody>
                {rows.map((r, i) => (
                  <tr key={i}>
                    <td><button type="button" class="link" onClick={() => { fileView.value = { source: null, filter: "all", query: r.path }; openFile.value = r.file; screen.value = "files"; }}>{r.path}</button><span class="dim">{bytes(r.size)}</span></td>
                    <td>{why[r.why] ?? r.why}</td>
                    <td>
                      <span class="status"><Mark kind={r.result === "passed" ? "tested" : r.result === "failed" ? "problem" : "caution"} size={16} />{r.result === "passed" ? "Identical" : r.result === "failed" ? "Failed" : "Could not judge"}</span>
                      {r.note && <p>{r.note}</p>}
                      <details><summary>Hashes</summary>Recorded <Hash value={r.expected} /> Restored <Hash value={r.actual} /></details>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          )}
        </div>
      </Reveal>
    </li>
  );
}
