import { useState } from "preact/hooks";
import { call } from "../api";
import { fileView, message, overview, showFiles, screen } from "../store";
import { Button, Dialog } from "../ui";

/** Runs a request, keeping any error inside the dialog it belongs to. */
export function useRequest() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const run = async <T,>(f: () => Promise<T>): Promise<T | undefined> => {
    setBusy(true);
    setError("");
    try {
      return await f();
    } catch (e) {
      setError(message(e));
      return undefined;
    } finally {
      setBusy(false);
    }
  };
  return { busy, error, run, setError };
}
export const Problem = ({ text }: { text: string }) => (text ? <p class="error" role="alert">{text}</p> : null);

export function Rename({ id, name, close }: { id: number; name: string; close: () => void }) {
  const [v, setV] = useState(name);
  const { busy, error, run } = useRequest();
  const save = async (e: Event) => {
    e.preventDefault();
    if ((await run(() => call("rename_place", { id, name: v }).then(() => true)))) close();
  };
  return (
    <Dialog title="Rename" onClose={close} footer={<><Button onClick={close}>Cancel</Button><Button look="primary" type="submit" form="rename" disabled={busy || !v.trim()}>Rename</Button></>}>
      <form id="rename" onSubmit={save}>
        <label class="stack">Name in Backproof<input type="text" autoFocus value={v} maxLength={80} onInput={(e) => setV(e.currentTarget.value)} /></label>
        <p class="dim">The folder itself keeps its name.</p>
        <Problem text={error} />
      </form>
    </Dialog>
  );
}

export function Remove({ id, close }: { id: number; close: () => void }) {
  const { busy, error, run } = useRequest();
  const s = overview.value?.sources.find((s) => s.id === id || s.copies.some((c) => c.id === id));
  const p = s?.id === id ? s : s?.copies.find((c) => c.id === id);
  if (!p) return null;
  const source = p.role === "source";
  const go = async () => {
    if (!(await run(() => call("remove_place", { id }).then(() => true)))) return;
    if (source && fileView.value.source === id && screen.value === "files") showFiles("all");
    close();
  };
  return (
    <Dialog title={source ? `Stop protecting ${p.name}?` : `Stop tracking ${p.name}?`} onClose={close} footer={<><Button onClick={close}>Keep it</Button><Button look="danger" disabled={busy} onClick={go}>{source ? "Stop protecting" : "Stop tracking"}</Button></>}>
      <p>No file is deleted. {source ? "Backproof forgets this folder, its recorded versions and what it knows about the copies." : "Backproof forgets this copy and stops checking it."}</p>
      {p.role === "managed" && <p>The backup stays in <strong>{p.path}</strong> and can still be opened with your recovery key.</p>}
      <p class="dim">This cannot be undone. Export a report first if you want to keep the record.</p>
      <Problem text={error} />
    </Dialog>
  );
}
