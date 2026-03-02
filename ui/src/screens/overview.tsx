import { useState } from "preact/hooks";
import { attention, driveLabel, isVerified, type Item } from "../attention";
import { ago, bytes, count, files, list, num, sentence } from "../format";
import { attempt, dialog, finder, go, locate, openDrill, overview, perform, showFiles } from "../store";
import type { Drill, Drive, Overview as Data, Place, Source, WhatIf } from "../types";
import { Button, Icon, Mark, Menu, Path, Reveal } from "../ui";
import { verdicts } from "../words";
import type { Verdict } from "../types";

export function Overview({ o }: { o: Data }) {
  return (
    <div class="page overview">
      <Question o={o} />
      <div class="pair">
        <Attention items={attention(o)} />
        <LastTest d={o.last_drill} o={o} />
      </div>
      <Folders sources={o.sources} />
    </div>
  );
}

// ---- the question, answered per drive ----

/** Starts with the drive whose failure would hurt most. */
function worst(o: Data): Drive | undefined {
  const risk = (d: Drive) => d.what_if.affected - d.what_if.recoverable;
  const originals = (d: Drive) => o.sources.filter((s) => s.drive === d.id).length;
  return [...o.drives].sort((a, b) => risk(b) - risk(a) || b.what_if.affected - a.what_if.affected || originals(b) - originals(a))[0];
}

function Question({ o }: { o: Data }) {
  const [picked, pick] = useState<number | null>(null);
  const d = o.drives.find((d) => d.id === picked) ?? worst(o);
  if (!d) return null;
  return (
    <section class="question" aria-label="What if a drive failed">
      <div data-tauri-drag-region>
        <h1 aria-live="polite"><Answer d={d} o={o} /></h1>
      </div>
      <fieldset class="bay">
        <legend class="sr">Choose the drive that fails</legend>
        {o.drives.map((x) => <DrivePlate key={x.id} d={x} o={o} on={x.id === d.id} pick={() => pick(x.id)} />)}
        {o.drives.length === 1 && (
          <button type="button" class="slot vacant" onClick={() => (dialog.value = { kind: "add_copy", source: o.sources[0].id })}>
            <span><strong>No second drive</strong><span class="dim">Add a copy on another drive</span></span>
          </button>
        )}
      </fieldset>
      <Breakdown w={d.what_if} />
      {!d.known && <p class="note"><Mark kind="caution" size={16} />Backproof cannot tell which physical drive this is, so copies on it never count as separate.</p>}
    </section>
  );
}

function Answer({ d, o }: { d: Drive; o: Data }) {
  const w = d.what_if;
  const name = <em>{driveLabel(d)}</em>;
  if (!w.affected) {
    const held = o.sources.flatMap((s) => s.copies).filter((c) => c.drive === d.id).map((c) => c.name);
    if (w.untouched) return <>If {name} failed today, your originals would be untouched.{held.length > 0 && ` You would lose ${list(held)}.`}</>;
    return <>Check your folders once to find out what losing {name} would cost you.</>;
  }
  if (w.recoverable === w.affected) return <>If {name} failed today, you could get back <b class="good">all {files(w.affected)}</b>.</>;
  if (!w.recoverable) return <>If {name} failed today, <b class="bad">none of its {files(w.affected)}</b> {w.affected === 1 ? "has" : "have"} a verified copy elsewhere.</>;
  return <>If {name} failed today, you could get back <b>{num(w.recoverable)} of {files(w.affected)}</b>.</>;
}

const kinds = { internal: "Built in", external: "External", network: "Network", unknown: "Cannot be identified" };
function DrivePlate({ d, o, on, pick }: { d: Drive; o: Data; on: boolean; pick: () => void }) {
  const all = o.sources.flatMap((s) => [s as Place, ...s.copies]).filter((p) => p.drive === d.id);
  const v = d.volumes.find((v) => v.connected) ?? d.volumes[0];
  return (
    <label class="slot" data-on={on}>
      <input type="radio" name="drive" class="sr" checked={on} onChange={pick} />
      <span class="drive" data-away={!d.connected}>
        <span class="drive-pins" aria-hidden="true" />
        <span class="drive-name" title={driveLabel(d)}>{driveLabel(d)}</span>
        <span class="drive-kind">{kinds[d.kind]}{d.volumes.length > 1 && `, ${d.volumes.length} partitions`}</span>
        <span class="drive-foot">
          <span class="led" aria-hidden="true" />
          {d.connected ? (v && v.total > 0 ? `${bytes(v.free)} free of ${bytes(v.total)}` : "Connected") : `Away, seen ${ago(d.last_seen, o.now)}`}
        </span>
        <span class="sr">. Holds {list(all.map((p) => p.name)) || "nothing tracked"}.</span>
      </span>
    </label>
  );
}

const parts: { key: keyof WhatIf; text: string; about: string }[] = [
  { key: "recoverable", text: "Verified on another drive", about: "Read and compared, on hardware that would survive" },
  { key: "uncertain", text: "Verified, drive unknown", about: "The copy is good, but it may be on the same hardware" },
  { key: "unverified", text: "Listed, never read", about: "A backup lists these files, but nothing has proved it" },
  { key: "older", text: "Older version only", about: "You would get back an earlier version" },
  { key: "lost", text: "Nothing to recover", about: "No usable copy on another drive" },
];
function Breakdown({ w }: { w: WhatIf }) {
  let at = 0;
  return (
    <div class="breakdown" data-none={!w.affected}>
      <div class="bar" aria-hidden="true">
        {parts.map(({ key }) => {
          const from = at;
          at += w.affected ? w[key] / w.affected : 0;
          return <span key={key} class={`seg seg-${key}`} style={{ clipPath: `inset(0 ${Math.max(0, (1 - at) * 100)}% 0 ${from * 100}%)` }} />;
        })}
      </div>
      <ul class="legend">
        {w.affected ? parts.filter((p) => w[p.key] > 0).map((p) => (
          <li key={p.key} title={p.about}>
            <span class={`swatch seg-${p.key}`} aria-hidden="true" />
            <strong>{num(w[p.key])}</strong> {p.text.toLowerCase()}
          </li>
        )) : <li>No originals on this drive have been checked.</li>}
        {w.affected > 0 && w.at_risk_bytes > 0 && <li class="dim push">{bytes(w.at_risk_bytes)} at risk</li>}
      </ul>
    </div>
  );
}

// ---- needs attention ----

function Attention({ items }: { items: Item[] }) {
  const [all, setAll] = useState(false);
  const shown = all ? items : items.slice(0, 5);
  return (
    <section aria-labelledby="attention">
      <h2 id="attention">Needs attention</h2>
      {items.length ? (
        <ul class="attention">
          {shown.map((i) => (
            <li key={i.id}>
              <Mark kind={i.tone === "bad" ? "problem" : i.tone === "caution" ? "caution" : "listed"} />
              <div>
                <h3>{i.title}</h3>
                {i.about && <p>{i.about}</p>}
              </div>
              {i.act && <Button onClick={() => perform(i.act!)} aria-label={`${i.label}: ${i.title}`}>{i.label}</Button>}
            </li>
          ))}
        </ul>
      ) : (
        <p class="calm"><Mark kind="verified" />Nothing right now. Everything on record was checked recently and matches.</p>
      )}
      {items.length > 5 && <button type="button" class="link" aria-expanded={all} onClick={() => setAll(!all)}>{all ? "Show fewer" : `Show ${items.length - 5} more`}</button>}
    </section>
  );
}

function LastTest({ d, o }: { d: Drill | null; o: Data }) {
  const target = d ? o.sources.flatMap((s) => s.copies).find((c) => c.id === d.place) : o.sources.flatMap((s) => s.copies).find((c) => c.connected && (c.last_backup || c.role === "mirror") && c.last_check);
  const n = d ? d.passed + d.failed + d.inconclusive : 0;
  return (
    <section class="last-test" aria-labelledby="last-test">
      <h2 id="last-test">Last restore test</h2>
      {d ? (
        <>
          <p class="big"><Mark kind={d.failed ? "problem" : d.inconclusive ? "caution" : "tested"} size={22} />{sentence(ago(d.started, o.now))}</p>
          <p>{d.failed ? `${count(d.failed, "file")} of ${num(n)} did not come back intact` : d.passed === n ? `${n === 1 ? "The 1 file tried" : `All ${num(n)} files tried`} came back identical` : `${num(d.passed)} of ${files(n)} came back identical, ${num(d.inconclusive)} could not be judged`} from {d.place_name}.</p>
          <p class="dim">A test is a sample. {num(d.ever_tested)} of the files stored there {d.ever_tested === 1 ? "has" : "have"} been tested so far.</p>
        </>
      ) : (
        <p>No file has been brought back from a copy yet. Until one has, recovery is only a plan.</p>
      )}
      <div class="actions">
        {target && <Button disabled={!target.connected || o.jobs.some((j) => j.kind === "drill" && j.place === target.id)} onClick={() => attempt("drill", { place: target.id })}>Test a restore now</Button>}
        {d && <button type="button" class="link" onClick={() => { openDrill.value = d.id; go("drills"); }}>See what was tested</button>}
      </div>
    </section>
  );
}

// ---- folders ----

function Folders({ sources }: { sources: Source[] }) {
  return (
    <section class="folders" aria-labelledby="folders">
      <div class="folders-head">
        <h2 id="folders">Protected folders</h2>
        <span class="col"><Mark kind="listed" size={15} tone="quiet" />Backed up</span>
        <span class="col"><Mark kind="verified" size={15} tone="quiet" />Verified</span>
        <span class="col"><Mark kind="tested" size={15} tone="quiet" />Restore tested</span>
      </div>
      {sources.map((s) => <Folder key={s.id} s={s} start={sources.length < 3} />)}
      <Button look="quiet" icon="plus" class="add-folder" onClick={() => (dialog.value = { kind: "add" })}>Protect another folder</Button>
    </section>
  );
}

function Tier({ label, n, of, part, note, onClick }: { label: string; n: number; of: number; part?: number; note?: string; onClick: () => void }) {
  return (
    <button type="button" class="tier" onClick={onClick}>
      <span class="tier-label">{label} </span>
      <span class="tier-n">{of ? <><strong>{num(n)}</strong> of {num(of)}<span class="sr"> files</span></> : "Nothing yet"}</span>
      <span class="meter" aria-hidden="true">
        <span class="meter-all" style={{ transform: `scaleX(${of ? n / of : 0})` }} />
        {part !== undefined && <span class="meter-part" style={{ transform: `scaleX(${of ? part / of : 0})` }} />}
      </span>
      {note && <span class="tier-note">{note}</span>}
    </button>
  );
}

function Folder({ s, start }: { s: Source; start: boolean }) {
  const [open, setOpen] = useState(start);
  const b = s.buckets;
  const ok = isVerified(s);
  const separate = b.one + b.many;
  const id = `copies-${s.id}`;
  return (
    <article class="folder">
      <div class="folder-row">
        <button type="button" class="folder-name" aria-expanded={open} aria-controls={id} onClick={() => setOpen(!open)}>
          <span class="twist" data-open={open}><Icon name="chevron" size={14} /></span>
          <span>
            <strong>{s.name}</strong>
            <span class="dim">{s.files ? `${files(s.files)}, ${bytes(s.bytes)}` : s.last_check ? "Empty folder" : "Not checked yet"}</span>
          </span>
        </button>
        <Tier label="Backed up" n={b.unverified + ok} of={s.files} onClick={() => showFiles(b.none || b.outdated ? "unprotected" : "all", s.id)} />
        <Tier label="Verified" n={ok} part={separate} of={s.files} note={b.same_drive ? `${num(b.same_drive)} on the same drive only` : undefined} onClick={() => showFiles(ok ? "protected" : "unprotected", s.id)} />
        <Tier label="Restore tested" n={s.tested} of={s.files} onClick={() => showFiles("tested", s.id)} />
      </div>
      <Reveal open={open} id={id}>
        <ul class="copies">
          <PlaceRow p={s} s={s} />
          {s.copies.map((c) => <PlaceRow key={c.id} p={c} s={s} />)}
          <li class="copies-add"><Button look="quiet" icon="plus" onClick={() => (dialog.value = { kind: "add_copy", source: s.id })}>Add a copy</Button></li>
        </ul>
      </Reveal>
    </article>
  );
}

const order: Verdict[] = ["damaged", "unreadable", "undetermined", "diverged", "missing", "outdated", "changing", "unverified", "set_aside", "match"];
function PlaceRow({ p, s }: { p: Place; s: Source }) {
  const jobs = overview.value?.jobs ?? [];
  const busy = (kind: string) => jobs.some((j) => j.place === p.id && j.kind === kind && j.state !== "paused");
  const v = p.verdicts ?? {};
  const role = { source: "Original", mirror: "Your own copy", managed: "Managed backup" }[p.role];
  const kept = p.role !== "source";
  const same = kept && p.drive === s.drive;
  const seen = order.filter((k) => (v[k] ?? 0) > 0);
  const times = [
    p.last_backup && `Backed up ${ago(p.last_backup)}`,
    p.last_check && p.last_check !== p.last_backup && `checked ${ago(p.last_check)}`,
    p.last_full && `read in full ${ago(p.last_full)}`,
    p.last_drill && `restore tested ${ago(p.last_drill)}`,
  ].filter(Boolean).join(", ");
  return (
    <li class="copy" data-role={p.role}>
      <span class="copy-node" aria-hidden="true" />
      <div class="copy-main">
        <h3 class="tagged">{p.name}{!p.connected && <span class="tag">Not connected</span>}{same && <span class="tag caution">Same physical drive</span>}{kept && !p.drive_known && <span class="tag caution">Drive not identified</span>}</h3>
        <p class="dim">{role} on {p.volume}. <Path path={p.path} /></p>
        {seen.length > 0 && (
          <p class="verdicts">
            {seen.map((k) => <span key={k} title={verdicts[k].about}><Mark kind={verdicts[k].mark} tone={verdicts[k].tone} size={15} /><strong>{num(v[k]!)}</strong> {k === "match" ? "identical" : k === "outdated" && v[k] !== 1 ? "older versions" : verdicts[k].text.toLowerCase()}</span>)}
          </p>
        )}
        <p class="dim">{times ? `${sentence(times)}.` : "Nothing recorded yet."}</p>
      </div>
      <div class="copy-actions">
        {p.role === "managed" ? (
          <Button disabled={!p.connected || busy("backup")} onClick={() => attempt("backup", { place: p.id })}>Back up now</Button>
        ) : (
          <Button disabled={!p.connected || busy("check")} onClick={() => attempt("check", { place: p.id })}>Check now</Button>
        )}
        <Menu label={`More for ${p.name}`} items={[
          { label: p.role === "managed" ? "Read back every file" : "Read every file again", disabled: !p.connected || (p.role === "managed" && !p.last_backup), run: () => void attempt("check", { place: p.id, full: true }) },
          p.role === "managed" ? { label: "Check its structure", disabled: !p.connected || !p.last_backup, run: () => void attempt("check", { place: p.id }) } : null,
          kept ? { label: "Test a restore", disabled: !p.connected || (!p.last_check && !p.last_backup), run: () => void attempt("drill", { place: p.id }) } : null,
          kept ? null : { label: "Check with all copies", run: () => void attempt("check", { place: p.id, copies: true }) },
          kept ? null : { label: "Recover this folder…", disabled: !s.copies.length, run: () => { dialog.value = { kind: "restore_all", source: s.id }; } },
          !kept && s.extras ? { label: `Show ${files(s.extras)} found only in copies`, run: () => showFiles("extras", s.id) } : null,
          { label: finder(), disabled: !p.connected, run: () => void locate(p.id) },
          { label: "Rename…", run: () => { dialog.value = { kind: "rename", id: p.id, name: p.name }; } },
          { label: kept ? "Stop tracking this copy…" : "Stop protecting this folder…", danger: true, run: () => { dialog.value = { kind: "remove", id: p.id }; } },
        ]} />
      </div>
    </li>
  );
}
