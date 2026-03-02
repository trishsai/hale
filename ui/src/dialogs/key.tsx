import { useEffect, useState } from "preact/hooks";
import { call, pickFolder } from "../api";
import { finder, show, toast } from "../store";
import { Button, Dialog } from "../ui";
import { Problem, useRequest } from "./manage";

export function RecoveryKey({ close }: { close: () => void }) {
  const [key, setKey] = useState<string | null>(null);
  const [kept, setKept] = useState(false);
  const { busy, error, run } = useRequest();
  useEffect(() => { void run(async () => setKey(await call<string | null>("reveal_key"))); }, []);
  const sheet = async () => {
    const dest = await pickFolder("Choose where to save the recovery sheet");
    if (!dest) return;
    const f = await run(() => call<string>("save_key_sheet", { dest }));
    if (f) {
      setKept(true);
      toast("Recovery sheet saved.", "info", { label: finder(), run: () => void show(f) });
    }
  };
  const done = async () => {
    if (await run(() => call("confirm_key_saved").then(() => true))) close();
  };
  return (
    <Dialog title="Save your recovery key" onClose={close} footer={<><Button onClick={close}>Later</Button><Button look="primary" disabled={!kept || busy} onClick={done}>Done</Button></>}>
      <p>Your managed backups are encrypted. If this computer is lost, this key is the only way to open them. Nobody can reset it for you.</p>
      {key ? <output class="key" aria-label="Recovery key">{key.split("-").map((g, i) => <span key={i}>{g}</span>)}</output> : !busy && <p class="note">The key is not in this computer’s keychain. Enter it again in Settings.</p>}
      <div class="actions"><Button disabled={!key || busy} onClick={sheet}>Save a recovery sheet…</Button></div>
      <p class="dim">Print it, or keep it on a drive or in a password manager that is not this computer. Do not store it beside the backup, because anyone holding both can read your files.</p>
      <label class="check"><input type="checkbox" checked={kept} onChange={(e) => setKept(e.currentTarget.checked)} />I have a copy somewhere other than this computer</label>
      <Problem text={error} />
    </Dialog>
  );
}

export function EnterKey({ close }: { close: () => void }) {
  const [v, setV] = useState("");
  const { busy, error, run } = useRequest();
  const save = async (e: Event) => {
    e.preventDefault();
    if (await run(() => call("enter_key", { key: v }).then(() => true))) {
      toast("The key opens your backup and is back in the keychain.");
      close();
    }
  };
  return (
    <Dialog title="Enter your recovery key" onClose={close} footer={<><Button onClick={close}>Cancel</Button><Button look="primary" type="submit" form="enter" disabled={busy || !v.trim()}>{busy ? "Trying it…" : "Check and store"}</Button></>}>
      <form id="enter" onSubmit={save}>
        <p>Use this if the keychain entry was lost. The key is tried on a connected backup before it is stored.</p>
        <label class="stack">Recovery key<input type="text" class="mono" autoFocus autocomplete="off" autocapitalize="characters" spellcheck={false} value={v} onInput={(e) => setV(e.currentTarget.value)} /></label>
        <Problem text={error} />
      </form>
    </Dialog>
  );
}
