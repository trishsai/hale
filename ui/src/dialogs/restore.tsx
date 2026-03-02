import { useEffect, useState } from "preact/hooks";
import { call, pickFolder } from "../api";
import { bytes, dateTime, files, list, num, split } from "../format";
import { overview, toast, watch } from "../store";
import type { Choice, FileDetail, RestoreAllPreview, RestorePreview } from "../types";
import { Button, Dialog, Hash, Mark, Path } from "../ui";
import { Problem, useRequest } from "./manage";

const Where = ({ dest, choose, busy }: { dest: string | null; choose: () => void; busy: boolean }) => (
  <div class="picker" data-set={!!dest}>
    <Mark kind="listed" size={22} tone="quiet" />
    <div>{dest ? <strong><Path path={dest} /></strong> : <span class="dim">Choose where to put it. Nothing there will be replaced.</span>}</div>
    <Button autoFocus disabled={busy} onClick={choose}>{dest ? "Change…" : "Choose folder…"}</Button>
  </div>
);

export function RestoreOne({ file, choice, close }: { file: number; choice: string; close: () => void }) {
  const [f, setF] = useState<FileDetail | null>(null);
  const [pick, setPick] = useState(choice);
  const [dest, setDest] = useState<string | null>(null);
  const [p, setP] = useState<RestorePreview | null>(null);
  const { busy, error, run, setError } = useRequest();
  useEffect(() => { void run(async () => setF(await call<FileDetail>("file", { id: file }))); }, []);
  useEffect(() => {
    setP(null);
    if (dest) void run(async () => setP(await call<RestorePreview>("preview_restore", { file, choice: pick, dest })));
  }, [dest, pick]);
  const c = f?.choices.find((c) => c.id === pick);
  const choose = async () => {
    const d = await pickFolder("Choose where to put the restored file");
    if (d) { setError(""); setDest(d); }
  };
  const begin = async () => {
    const id = await run(() => call<number>("restore", { dest, items: [{ file, choice: pick }] }));
    if (id === undefined) return;
    watch(id);
    toast("Restoring. You will see a message when the file has been checked and is in place.");
    close();
  };
  const name = (c: Choice) => `${{ current: "Current version", older: "Earlier version", unknown: "Not on record", damaged: "Failed its last check" }[c.relation]}, saved ${dateTime(c.modified_ms)}, from ${c.place}${c.connected ? "" : " (not connected)"}`;
  return (
    <Dialog title={`Restore ${f ? split(f.path)[1] : "file"}`} wide onClose={close} footer={<><Button onClick={close}>Cancel</Button><Button look="primary" disabled={!p || p.blocked || busy} onClick={begin}>Restore a copy here</Button></>}>
      {f && (
        <label class="stack">Version
          <select value={pick} onChange={(e) => setPick(e.currentTarget.value)}>{f.choices.map((c) => <option key={c.id} value={c.id} disabled={!c.connected}>{name(c)}</option>)}</select>
        </label>
      )}
      {c && (
        <dl class="facts">
          <dt>Evidence</dt><dd>{c.evidence}</dd>
          <dt>Size</dt><dd>{bytes(c.size)}</dd>
          <dt>BLAKE3</dt><dd><Hash value={c.hash} /></dd>
        </dl>
      )}
      <Where dest={dest} choose={choose} busy={busy} />
      {p && (
        <div class="preview">
          <p>The file will be saved as <strong><Path path={p.target} /></strong></p>
          {p.renamed && <p class="dim">A file with the original name is already there, so this one gets a new name.</p>}
          {p.warnings.map((w) => <p key={w} class="note"><Mark kind={p.blocked ? "problem" : "caution"} size={16} />{w}</p>)}
        </div>
      )}
      <Problem text={error} />
    </Dialog>
  );
}

export function RestoreAll({ source, close }: { source: number; close: () => void }) {
  const s = overview.value?.sources.find((s) => s.id === source);
  const [older, setOlder] = useState(false);
  const [dest, setDest] = useState<string | null>(null);
  const [p, setP] = useState<RestoreAllPreview | null>(null);
  const { busy, error, run } = useRequest();
  useEffect(() => { void run(async () => setP(await call<RestoreAllPreview>("preview_restore_all", { source, older, dest: dest ?? undefined }))); }, [older, dest]);
  if (!s) return null;
  const n = p ? p.verified + p.unverified + p.older : 0;
  const begin = async () => {
    const id = await run(() => call<number>("restore", { all: true, source, older, dest }));
    if (id === undefined) return;
    watch(id);
    toast("Recovering. Every file is checked before it is put in place.");
    close();
  };
  return (
    <Dialog title={`Recover ${s.name}`} wide onClose={close} footer={<><Button onClick={close}>Cancel</Button><Button look="primary" disabled={!dest || !n || !p?.fits || busy} onClick={begin}>{n ? `Recover ${files(n)}` : "Recover"}</Button></>}>
      <p>Brings back the best available version of every file into a new folder. The originals and the backups are not touched.</p>
      {p && (
        <ul class="tally" aria-live="polite">
          <li><Mark kind="verified" />{files(p.verified)} verified, from connected drives</li>
          {p.unverified > 0 && <li><Mark kind="listed" />{files(p.unverified)} listed in a backup but never read back</li>}
          {p.older > 0 && <li><Mark kind="caution" />{num(p.older)} only as an earlier version</li>}
          {p.without > 0 && <li><Mark kind="empty" tone="bad" />{files(p.without)} cannot be recovered from what is connected</li>}
        </ul>
      )}
      {!!p?.offline.length && <p class="note"><Mark kind="caution" size={16} />Connect {list(p.offline)} to include what it holds.</p>}
      <label class="check"><input type="checkbox" checked={older} onChange={(e) => setOlder(e.currentTarget.checked)} />Use an earlier version when the current one is not available</label>
      <Where dest={dest} choose={async () => setDest((await pickFolder("Choose where to put the recovered folder")) ?? dest)} busy={busy} />
      {p && <p class={p.fits ? "dim" : "error"}>Needs {bytes(p.bytes)}{p.free !== null && `. ${bytes(p.free)} free there`}{p.fits ? "." : ", which is not enough."}</p>}
      <Problem text={error} />
    </Dialog>
  );
}

interface Opened { repo: string; token: number; snapshots: { id: string; time: number }[] }
export function OpenBackup({ close }: { close: () => void }) {
  const [path, setPath] = useState<string | null>(null);
  const [key, setKey] = useState("");
  const [o, setO] = useState<Opened | null>(null);
  const [snap, setSnap] = useState("");
  const [dest, setDest] = useState<string | null>(null);
  const { busy, error, run } = useRequest();
  const open = async (e: Event) => {
    e.preventDefault();
    const v = await run(() => call<Opened>("open_backup", { path, key: key || undefined }));
    if (v) { setO(v); setSnap(v.snapshots[0]?.id ?? ""); }
  };
  const begin = async () => {
    const id = await run(() => call<number>("recover_backup", { repo: o!.repo, snapshot: snap, token: o!.token, dest }));
    if (id === undefined) return;
    watch(id);
    toast("Recovering. Files are compared with the manifest stored in the backup.");
    close();
  };
  return (
    <Dialog title="Recover from an existing backup" wide onClose={close}
      footer={<><Button onClick={close}>Cancel</Button>{o ? <Button look="primary" disabled={!dest || !snap || busy} onClick={begin}>Recover files</Button> : <Button look="primary" type="submit" form="open-backup" disabled={!path || busy}>{busy ? "Opening…" : "Open backup"}</Button>}</>}>
      {!o ? (
        <form id="open-backup" onSubmit={open}>
          <p>Use this on a new computer, or when Backproof’s own history is gone. You need the backup folder and its recovery key.</p>
          <div class="picker" data-set={!!path}><Mark kind="listed" size={22} tone="quiet" /><div>{path ? <strong><Path path={path} /></strong> : <span class="dim">The folder named “Backproof - …”</span>}</div><Button autoFocus onClick={async () => setPath((await pickFolder("Choose the backup folder")) ?? path)}>{path ? "Change…" : "Choose folder…"}</Button></div>
          <label class="stack">Recovery key<input type="text" class="mono" autocomplete="off" spellcheck={false} value={key} onInput={(e) => setKey(e.currentTarget.value)} /></label>
          <p class="dim">Leave the key empty to use the one in this computer’s keychain.</p>
        </form>
      ) : o.snapshots.length ? (
        <>
          <label class="stack">State of the folder on<select value={snap} onChange={(e) => setSnap(e.currentTarget.value)}>{o.snapshots.map((s) => <option key={s.id} value={s.id}>{dateTime(s.time)}</option>)}</select></label>
          <Where dest={dest} choose={async () => setDest((await pickFolder("Choose where to put the recovered files")) ?? dest)} busy={busy} />
          <p class="dim">A new folder is created there. The backup is only read.</p>
        </>
      ) : <p>This backup opens, but holds no completed backup yet.</p>}
      <Problem text={error} />
    </Dialog>
  );
}
