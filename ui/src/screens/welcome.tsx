import { dialog, go } from "../store";
import { Button, Logo, Mark } from "../ui";

export function Welcome() {
  return (
    <div class="welcome">
      <div class="brand" data-tauri-drag-region><Logo size={30} /><span>Backproof</span></div>
      <h1>If a drive failed today, which of your files could you get back?</h1>
      <p class="lead">Backproof reads your files and their copies, compares them, and practises restoring them, so the answer is something you have checked rather than hoped for.</p>
      <ul class="ladder">
        <li><Mark kind="listed" size={28} /><div><h2>Backed up</h2><p>A copy is listed somewhere. Nobody has looked inside it yet.</p></div></li>
        <li><Mark kind="verified" size={28} /><div><h2>Verified</h2><p>The copy was read from start to end and matches the original exactly.</p></div></li>
        <li><Mark kind="tested" size={28} /><div><h2>Restore tested</h2><p>The file was brought back from the copy, checked, and cleaned up again.</p></div></li>
      </ul>
      <div class="actions">
        <Button look="primary" onClick={() => (dialog.value = { kind: "add" })}>Choose a folder to protect</Button>
        <Button look="quiet" onClick={() => (dialog.value = { kind: "open_backup" })}>Recover files from an existing backup</Button>
        <Button look="quiet" onClick={() => go("settings")}>Settings</Button>
      </div>
      <p class="dim">Everything stays on this computer and your drives. Backproof has no account and sends nothing anywhere.</p>
    </div>
  );
}
