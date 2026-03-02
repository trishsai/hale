import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { call } from "../api";
import { ago, bytes, dateTime, split } from "../format";
import { dialog, finder, locate, message, openFile, revision, toast } from "../store";
import type { Choice, FileDetail, Issue } from "../types";
import { Button, Fold, Hash, IconButton, Mark } from "../ui";
import { fileLabel, type Label, reasons, verdicts } from "../words";

const reviewable: Issue[] = ["original_unexplained", "original_older", "original_emptied", "undetermined", "copy_diverged"];

export function Detail({ id }: { id: number }) {
  const [f, setF] = useState<FileDetail | null>(null);
  const [gone, setGone] = useState("");
  const rev = revision.value;
  useEffect(() => {
    let live = true;
    call<FileDetail>("file", { id }).then((v) => live && setF(v), (e) => live && setGone(message(e)));
    return () => { live = false; };
  }, [id, rev]);
  const close = () => {
    openFile.value = null;
    document.getElementById("file-list")?.focus();
  };
  if (!f) return <aside class="detail" aria-busy={!gone}><header><div>{gone && <p>{gone}</p>}</div><IconButton icon="close" label="Close details" onClick={close} /></header></aside>;
  const [dir, name] = split(f.path);
  const l = fileLabel({ ...f, unread: !f.versions.length });
  const decide = async (cmd: "accept" | "retire", said: string) => {
    try {
      await call(cmd, { files: [f.id] });
      toast(said);
      if (cmd === "retire") close();
    } catch (e) {
      toast(message(e), "bad");
    }
  };
  return (
    <aside class="detail" aria-label={`Details of ${name}`}>
      <header>
        <div>
          <h2>{name}</h2>
          <p class="dim">{f.source_name}{dir && `/${dir}`}</p>
        </div>
        <IconButton icon="close" label="Close details" onClick={close} />
      </header>
      <div class={`verdict tone-${l.tone}`}>
        <Mark kind={l.mark} tone={l.tone} size={22} />
        <div>
          <strong>{l.text}</strong>
          <p>{l.about}</p>
          {f.issue === "original_missing" && <div class="actions"><Button onClick={() => decide("retire", "Marked as deleted on purpose. Its copies were left alone.")}>I deleted it on purpose</Button></div>}
          {f.issue && reviewable.includes(f.issue) && f.original?.state === "present" && <div class="actions"><Button onClick={() => decide("accept", "Accepted. The original as it is now is the recorded version.")}>The original is right</Button></div>}
        </div>
      </div>
      <Lineage f={f} />
      <Versions f={f} />
      <Fold title="Recorded versions and hashes">
        <ol class="versions">
          {f.versions.map((v) => (
            <li key={v.id}>
              <strong>{v.current ? "Current" : "Earlier"}</strong>
              <span class="dim">{reasons[v.reason] ?? v.reason} {ago(v.recorded)}, {bytes(v.size)}, saved {dateTime(v.modified)}</span>
              <Hash value={v.hash} />
            </li>
          ))}
          {!f.versions.length && <li class="dim">Nothing recorded for this file yet.</li>}
        </ol>
      </Fold>
      <Fold title="What happened to this file">
        <ol class="trail">
          {f.events.map((e, i) => <li key={i}><time dateTime={new Date(e.ts).toISOString()}>{dateTime(e.ts)}</time><p>{e.message}</p></li>)}
          <li><time dateTime={new Date(f.first_seen).toISOString()}>{dateTime(f.first_seen)}</time><p>Backproof first saw this file.</p></li>
        </ol>
      </Fold>
    </aside>
  );
}

/** The original and its copies on one line. Picking one shows the evidence for that location. */
function Lineage({ f }: { f: FileDetail }) {
  const [at, setAt] = useState(0);
  const list = useRef<HTMLDivElement>(null);
  const glide = useRef<HTMLSpanElement>(null);
  const known = f.versions.length > 0;
  const original: Label = !f.original ? { text: "Not in the original folder", mark: "empty", tone: "quiet", about: "" }
    : f.original.state === "missing" ? { text: "Missing", mark: "empty", tone: "caution", about: "It was there before and is gone now." }
    : f.original.state === "unreadable" ? { text: "Could not be read", mark: "problem", tone: "bad", about: f.original.note ?? "" }
    : f.original.state === "cloud_only" ? { text: "Only in the cloud", mark: "caution", tone: "caution", about: "" }
    : f.original.state === "changing" ? { text: "In use during check", mark: "caution", tone: "caution", about: "" }
    : f.issue?.startsWith("original_") ? { text: "Changed, not accepted", mark: "caution", tone: "caution", about: "Its contents differ from the recorded version, and the change looked unusual." }
    : { text: known ? "Recorded" : "Not read yet", mark: known ? "verified" : "listed", tone: "quiet", about: known ? "Its contents are what every copy is compared with." : "" };
  const nodes = [
    { key: "o", place: f.source, title: "Original", where: f.source_volume, connected: f.source_connected, same: false, label: original, path: f.path, hash: f.original?.hash ?? null, size: f.original?.size, modified: f.original?.modified, read: f.original?.read_at, tested: null as number | null, note: f.original?.note, there: !!f.original && f.original.state !== "missing" },
    ...f.copies.map((c) => ({
      key: `c${c.place}`, place: c.place, title: c.name, where: c.volume, connected: c.connected, same: c.drive === f.source_drive, label: c.verdict ? verdicts[c.verdict] : { text: "Found here", mark: "listed" as const, tone: "quiet" as const, about: "" },
      path: c.path, hash: c.hash, size: c.size as number | undefined, modified: c.modified as number | undefined, read: c.read_at as number | null | undefined, tested: c.tested_at, note: c.note, there: c.state !== "missing",
    })),
  ];
  const n = nodes[Math.min(at, nodes.length - 1)];
  // The highlight travels between the original and a copy, so it is clear which one is shown.
  useLayoutEffect(() => {
    const el = list.current?.children[at + 1] as HTMLElement | undefined;
    if (el && glide.current) glide.current.style.transform = `translateY(${el.offsetTop}px) scaleY(${el.offsetHeight / 100})`;
  });
  const keys = (e: KeyboardEvent) => {
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: nodes.length - 1 }[e.key];
    if (to === undefined) return;
    e.preventDefault();
    const i = (to + nodes.length) % nodes.length;
    setAt(i);
    (list.current?.children[i + 1] as HTMLElement).focus();
  };
  return (
    <section class="lineage">
      <h3 id="where">Where it is</h3>
      <div ref={list} role="tablist" aria-orientation="vertical" aria-labelledby="where" class="nodes" onKeyDown={keys}>
        <span ref={glide} class="glide" aria-hidden="true" />
        {nodes.map((x, i) => (
          <button key={x.key} type="button" role="tab" id={`tab-${x.key}`} aria-selected={i === at} aria-controls="node" tabIndex={i === at ? 0 : -1} class="node" onClick={() => setAt(i)}>
            <Mark kind={x.label.mark} tone={x.label.tone} />
            <span><strong>{x.title}</strong><span class="dim">{x.connected ? x.where : `${x.where}, not connected`}{x.same && ", same drive"}</span></span>
            <span class={`text-${x.label.tone}`}>{x.label.text}</span>
          </button>
        ))}
        {nodes.length === 1 && <p class="dim lone">No copy of this file is known.</p>}
      </div>
      <div role="tabpanel" id="node" aria-labelledby={`tab-${n.key}`} class="node-panel" key={n.key}>
        {n.label.about && <p>{n.label.about}</p>}
        {n.note && <p>{n.note}</p>}
        <dl>
          {n.size !== undefined && <><dt>Size</dt><dd>{bytes(n.size)}</dd></>}
          {!!n.modified && <><dt>Last saved</dt><dd>{dateTime(n.modified)}</dd></>}
          <dt>Contents read</dt><dd>{n.read ? dateTime(n.read) : "Never"}</dd>
          {n.key !== "o" && <><dt>Restore tested</dt><dd>{n.tested ? dateTime(n.tested) : "Never"}</dd></>}
          {n.path !== f.path && <><dt>Name there</dt><dd>{n.path}</dd></>}
          <dt>BLAKE3</dt><dd><Hash value={n.hash} /></dd>
        </dl>
        {n.there && <Button look="quiet" disabled={!n.connected} onClick={() => locate(n.place, f.id)}>{finder()}</Button>}
      </div>
    </section>
  );
}

const rank = (c: Choice) => (c.recommended ? 0 : { current: 1, older: 2, unknown: 3, damaged: 4 }[c.relation]);
function Versions({ f }: { f: FileDetail }) {
  if (!f.choices.length) return null;
  const word: Record<Choice["relation"], Label> = {
    current: { text: "Current version", mark: "verified", tone: "good", about: "" },
    older: { text: "Earlier version", mark: "listed", tone: "quiet", about: "" },
    unknown: { text: "Not on record", mark: "caution", tone: "caution", about: "" },
    damaged: { text: "Failed its last check", mark: "problem", tone: "bad", about: "" },
  };
  return (
    <section class="restore-from">
      <h3>Bring back a version</h3>
      <ul>
        {[...f.choices].sort((a, b) => rank(a) - rank(b)).map((c) => {
          const w = word[c.relation];
          return (
            <li key={c.id}>
              <Mark kind={c.relation === "current" ? (c.tested_at ? "tested" : c.read_at ? "verified" : "listed") : w.mark} tone={w.tone} />
              <div>
                <strong class="tagged">{w.text}{c.recommended && <span class="tag good">Best evidence</span>}</strong>
                <span class="dim">{c.place}, saved {dateTime(c.modified_ms)}, {bytes(c.size)}</span>
                <p>{c.evidence}{!c.connected && " Connect its drive to restore from it."}</p>
              </div>
              <Button disabled={!c.connected} aria-label={`Restore the ${w.text.toLowerCase()} from ${c.place}, saved ${dateTime(c.modified_ms)}`} onClick={() => (dialog.value = { kind: "restore", file: f.id, choice: c.id })}>Restore…</Button>
            </li>
          );
        })}
      </ul>
    </section>
  );
}
