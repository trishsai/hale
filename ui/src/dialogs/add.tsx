import { useState } from "preact/hooks";
import { call, pickFolder } from "../api";
import { bytes } from "../format";
import { dialog, overview, refresh, toast } from "../store";
import type { Inspect, Place } from "../types";
import { Button, Dialog, Icon, Mark, Path } from "../ui";
import { Problem, useRequest } from "./manage";

const describe = (i: Inspect) => `${i.volume}, ${bytes(i.free)} free of ${bytes(i.total)}`;

export function AddFolder({ close }: { close: () => void }) {
  const [at, setAt] = useState<Inspect | null>(null);
  const { busy, error, run } = useRequest();
  const choose = async () => {
    const path = await pickFolder("Choose a folder to protect");
    if (path) await run(async () => setAt(await call<Inspect>("inspect", { path })));
  };
  const next = async () => {
    const id = await run(() => call<number>("add_source", { path: at!.path }));
    if (id === undefined) return;
    await refresh();
    dialog.value = { kind: "add_copy", source: id };
  };
  return (
    <Dialog title="Protect a folder" onClose={close} footer={<><Button onClick={close}>Cancel</Button><Button look="primary" disabled={!at || busy} onClick={next}>Continue</Button></>}>
      <p>Choose the folder that holds your originals. Backproof only reads it, and only looks inside folders you choose.</p>
      <Picker at={at} choose={choose} busy={busy} label="Choose folder…" />
      {at?.whole_volume && <p class="note"><Mark kind="caution" size={16} />This is a whole drive, up to {bytes(at.total - at.free)} to read the first time. Choosing just the folders that matter is faster and gives clearer answers.</p>}
      {at && !at.drive_known && <p class="note"><Mark kind="caution" size={16} />Backproof cannot tell which physical drive this is, so it will not count any copy as being on a separate one.</p>}
      <Problem text={error} />
    </Dialog>
  );
}

function Picker({ at, choose, busy, label }: { at: Inspect | null; choose: () => void; busy: boolean; label: string }) {
  return (
    <div class="picker" data-set={!!at}>
      <Icon name="folder" size={22} />
      <div>{at ? <><strong><Path path={at.path} /></strong><span class="dim">{describe(at)}</span></> : <span class="dim">No folder chosen</span>}</div>
      <Button autoFocus disabled={busy} onClick={choose}>{at ? "Change…" : label}</Button>
    </div>
  );
}

export function AddCopy({ source, close }: { source: number; close: () => void }) {
  const [role, setRole] = useState<"managed" | "mirror">("managed");
  const [at, setAt] = useState<Inspect | null>(null);
  const { busy, error, run, setError } = useRequest();
  const s = overview.value?.sources.find((s) => s.id === source);
  if (!s) return null;
  const fresh = !s.last_check;
  const choose = async () => {
    const path = await pickFolder(role === "managed" ? "Choose where to keep the backup" : "Choose the folder that holds your copy");
    if (path) await run(async () => setAt(await call<Inspect>("inspect", { path })));
  };
  const add = async () => {
    const id = await run(() => call<number>(role === "managed" ? "add_managed" : "add_mirror", { source, path: at!.path }));
    if (id === undefined) return;
    setAt(null);
    await refresh();
  };
  const begin = async (places: Place[]) => {
    const started = await run(async () => {
      if (!s.last_check) await call("check", { place: s.id });
      for (const c of places) {
        if (c.role === "managed" && !c.last_backup) await call("backup", { place: c.id });
        if (c.role === "mirror" && !c.last_check) await call("check", { place: c.id });
      }
      return true;
    });
    if (!started) return;
    if (overview.value?.key_needs_saving) dialog.value = { kind: "key" };
    else close();
    if (places.some((c) => !c.last_check && !c.last_backup) || fresh) toast("Started. You can keep working; progress is shown in the sidebar.");
  };
  const same = at && at.drive !== null && at.drive === s.drive;
  const pending = s.copies.filter((c) => !c.last_check && !c.last_backup);
  return (
    <Dialog title={fresh ? `Where are the copies of ${s.name}?` : `Add a copy of ${s.name}`} wide onClose={close}
      footer={
        at ? <><Button onClick={() => setAt(null)}>Back</Button><Button look="primary" disabled={busy} onClick={add}>{role === "managed" ? "Create backup here" : "Use this copy"}</Button></>
          : <><Button onClick={close}>{pending.length || fresh ? "Later" : "Cancel"}</Button>{(pending.length > 0 || fresh) && <Button look="primary" disabled={busy} onClick={() => begin(s.copies)}>{pending.length ? "Start checking and copying" : "Start the first check"}</Button>}</>
      }>
      {s.copies.length > 0 && (
        <ul class="rows slim">
          {s.copies.map((c) => <li key={c.id}><Mark kind={c.last_check || c.last_backup ? "verified" : "listed"} tone="quiet" /><div><strong>{c.name}</strong><span class="dim"><Path path={c.path} /></span></div>{c.drive === s.drive && <span class="tag caution">Same physical drive</span>}</li>)}
        </ul>
      )}
      <fieldset class="choices cards">
        <legend class="sr">Kind of copy</legend>
        <label class="choice"><input type="radio" name="role" checked={role === "managed"} onChange={() => { setRole("managed"); setAt(null); setError(""); }} />
          <span><strong>Make a managed backup</strong><span class="dim">Encrypted, keeps earlier versions, and stores only what changed. Made with Restic.</span></span></label>
        <label class="choice"><input type="radio" name="role" checked={role === "mirror"} onChange={() => { setRole("mirror"); setAt(null); setError(""); }} />
          <span><strong>Check a copy I already have</strong><span class="dim">A folder you copied or synced yourself. Backproof only ever reads it.</span></span></label>
      </fieldset>
      <Picker at={at} choose={choose} busy={busy} label={role === "managed" ? "Choose where…" : "Choose folder…"} />
      {at && role === "managed" && <p class="dim">A new folder named “Backproof - {s.name}” will be created inside it. Nothing already there is changed.</p>}
      {same && <p class="note"><Mark kind="caution" size={16} />This is on the same physical drive as the original. It helps if you delete a file by mistake, but not if the drive fails.</p>}
      {at && !at.drive_known && <p class="note"><Mark kind="caution" size={16} />Backproof cannot tell which physical drive this is, so it will not count it as separate.</p>}
      <Problem text={error} />
    </Dialog>
  );
}
