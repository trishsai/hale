import type { ComponentChildren } from "preact";
import { useEffect, useState } from "preact/hooks";
import { call } from "../api";
import { ago } from "../format";
import { app, attempt, dialog, go, message, overview, revision, toast } from "../store";
import type { Settings as Data } from "../types";
import { Button, Logo } from "../ui";
import { exportReport } from "./history";

const every: [number, string][] = [[0, "Never"], [1, "Every day"], [3, "Every 3 days"], [7, "Every week"], [14, "Every 2 weeks"], [30, "Every month"], [90, "Every 3 months"], [180, "Every 6 months"]];
const Field = ({ label, about, children }: { label: string; about?: string; children: ComponentChildren }) => (
  <label class="field"><span><strong>{label}</strong>{about && <span class="dim">{about}</span>}</span>{children}</label>
);

export function Settings() {
  const [s, setS] = useState<Data | null>(null);
  const [key, setKey] = useState<{ exists: boolean; saved_at: number | null } | null>(null);
  const rev = revision.value;
  useEffect(() => { call<Data>("settings").then(setS, (e) => toast(message(e), "bad")); }, []);
  useEffect(() => { call<typeof key>("key_status").then(setKey, () => {}); }, [rev]);
  if (!s) return <div class="page" />;
  const save = async (v: Partial<Data>) => {
    const next = { ...s, ...v };
    setS(next);
    const saved = await attempt<Data>("save_settings", { ...next });
    if (saved) setS(saved);
  };
  const days = (k: "quick_days" | "full_days" | "drill_days" | "backup_days") => (
    <select value={s[k]} onChange={(e) => save({ [k]: Number(e.currentTarget.value) })}>
      {(every.some(([n]) => n === s[k]) ? every : [...every, [s[k], `Every ${s[k]} days`] as [number, string]]).map(([n, t]) => <option key={n} value={n}>{t}</option>)}
    </select>
  );
  const number = (k: "stale_days" | "drill_files" | "drill_mb", unit: string, min: number, max: number) => (
    <span class="number"><input type="number" inputMode="numeric" min={min} max={max} value={s[k]} onChange={(e) => save({ [k]: Math.round(Number(e.currentTarget.value)) || min })} />{unit}</span>
  );
  const custom = !["gentle", "balanced", "full"].includes(s.speed);
  return (
    <div class="page settings">
      <header data-tauri-drag-region>
        <h1>Settings</h1>
        {!overview.value?.sources.length && <Button onClick={() => go("overview")}>Back</Button>}
      </header>
      <section>
        <h2>Schedule</h2>
        <p class="dim">Runs while Backproof is open and the drive is connected. If the time passes while it is closed, it catches up later.</p>
        <Field label="Look for changes" about="Lists every file and reads the ones that changed.">{days("quick_days")}</Field>
        <Field label="Back up" about="Managed backups only. Suspicious changes are held back for review.">{days("backup_days")}</Field>
        <Field label="Read every file in full" about="Finds silent damage. On a large drive this can take many hours.">{days("full_days")}</Field>
        <Field label="Test a restore" about="Brings sample files back and compares them.">{days("drill_days")}</Field>
        <Field label="Call a file “not checked recently” after">{number("stale_days", "days", 1, 3650)}</Field>
      </section>
      <section>
        <h2>Effort</h2>
        <fieldset class="choices">
          <legend>Reading speed</legend>
          {([["gentle", "Gentle", "Up to 40 MB/s, easy to work alongside"], ["balanced", "Balanced", "Up to 150 MB/s"], ["full", "Full speed", "As fast as the drives allow"]] as const).map(([v, t, about]) => (
            <label key={v} class="choice"><input type="radio" name="speed" checked={s.speed === v} onChange={() => save({ speed: v })} /><span><strong>{t}</strong><span class="dim">{about}</span></span></label>
          ))}
          <label class="choice"><input type="radio" name="speed" checked={custom} onChange={() => save({ speed: "80" })} /><span><strong>My own limit</strong>{custom && <span class="number"><input type="number" aria-label="Megabytes per second" min={1} max={10000} value={s.speed} onChange={(e) => save({ speed: String(Math.max(1, Math.round(Number(e.currentTarget.value)) || 1)) })} />MB/s</span>}</span></label>
        </fieldset>
        <label class="field"><span><strong>Work on battery power</strong><span class="dim">Off means checks and backups wait until the computer is plugged in. Restoring files is always allowed.</span></span><input type="checkbox" role="switch" class="switch" checked={s.run_on_battery} onChange={(e) => save({ run_on_battery: e.currentTarget.checked })} /></label>
        <Field label="Files per restore test">{number("drill_files", "files", 1, 500)}</Field>
        <Field label="Most data per restore test" about="Needs this much free space for a moment.">{number("drill_mb", "MB", 10, 1000000)}</Field>
      </section>
      <section>
        <h2>Recovery key</h2>
        <p>{key?.exists ? "Managed backups are encrypted. The key is in this computer’s keychain, and you need your own copy to open them anywhere else." : "A key is made when you create your first managed backup. It stays in this computer’s keychain."}</p>
        {key?.exists && <p class="dim">{key.saved_at ? `You confirmed saving it ${ago(key.saved_at)}.` : "You have not confirmed saving a copy yet."}</p>}
        <div class="actions">
          {key?.exists && <Button onClick={() => (dialog.value = { kind: "key" })}>Show or save the key…</Button>}
          {key?.exists && <Button look="quiet" onClick={() => (dialog.value = { kind: "enter_key" })}>Enter the key again…</Button>}
        </div>
      </section>
      <section>
        <h2>Files and reports</h2>
        <div class="actions">
          <Button onClick={() => (dialog.value = { kind: "open_backup" })}>Recover from an existing backup…</Button>
          <Button onClick={exportReport}>Export report…</Button>
        </div>
        <p class="dim">The report has a readable summary, a list of every file, the full history, and a BLAKE3 manifest that other tools can check.</p>
      </section>
      <section class="about">
        <Logo size={28} />
        <div>
          <p><strong>Backproof {app.value.version}</strong></p>
          <p class="dim">Open source under the MIT licence. Backups are stored by Restic (BSD 2-Clause). Licence texts for everything included are in THIRD-PARTY-NOTICES.txt inside the app. Backproof makes no network connections.</p>
        </div>
      </section>
    </div>
  );
}
