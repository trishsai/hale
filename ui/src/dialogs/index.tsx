import { dialog } from "../store";
import { AddCopy, AddFolder } from "./add";
import { EnterKey, RecoveryKey } from "./key";
import { OpenBackup, RestoreAll, RestoreOne } from "./restore";
import { Remove, Rename } from "./manage";

export function Dialogs() {
  const d = dialog.value;
  if (!d) return null;
  const close = () => (dialog.value = null);
  switch (d.kind) {
    case "add": return <AddFolder close={close} />;
    case "add_copy": return <AddCopy source={d.source} close={close} />;
    case "restore": return <RestoreOne file={d.file} choice={d.choice} close={close} />;
    case "restore_all": return <RestoreAll source={d.source} close={close} />;
    case "open_backup": return <OpenBackup close={close} />;
    case "key": return <RecoveryKey close={close} />;
    case "enter_key": return <EnterKey close={close} />;
    case "rename": return <Rename id={d.id} name={d.name} close={close} />;
    case "remove": return <Remove id={d.id} close={close} />;
  }
}
