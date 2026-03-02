# Architecture

```
ui/                       TypeScript and Preact. Shows what is recorded; decides nothing.
  │  one call: (command, JSON) → JSON, plus "changed" and "progress" events
src-tauri/                The window, native dialogs, the keychain. About 130 lines.
  │
crates/backproof-core/    Everything else, with no window code.
  ├─ SQLite               history, queue, evidence
  └─ Restic (bundled)     managed backups, run as a separate program

crates/dev-bridge/        Tests only: serves the real interface and core to a browser.
```

## Core modules

| Module | Job |
| --- | --- |
| `classify` | The rules. Pure functions from evidence to a verdict, with no input or output, so each can be tested alone. |
| `scan` | Lists a folder, decides what needs reading, reads it, records the result. |
| `drives` | Ties folders to volumes and volumes to physical drives. |
| `managed`, `restic` | Creates and reads Restic repositories. |
| `drill` | Restore tests. |
| `restore` | Recovery, staging, and names that never replace anything. |
| `status` | Turns evidence into each file's protection and the per-drive "what if" answers. |
| `engine` | The queue, one job at a time, schedules, battery, pause and resume. |
| `report` | Exports and manifests. |
| `api` | The one JSON entry point used by the app, the tests and the bridge. |

## What counts as evidence

A **version** is recorded contents: a BLAKE3 hash, a size and a date. The first check creates the baseline. After that, contents are compared with the record:

| The original… | Conclusion |
| --- | --- |
| changed, and its date moved forward | An edit. The new contents become the current version. |
| changed, but its date did not | Unexplained. Kept for review and held back from backups. |
| changed, and its date went backwards | Replaced by an older file? Kept for review. |
| had contents and is now empty | Kept for review. |

| A copy… | Verdict |
| --- | --- |
| equals the current version | Matches |
| equals an earlier version | Older version |
| used to match, then changed while its date did not | Probably damaged |
| used to match, then was written to | Changed separately |
| differs, and never matched | **Undetermined** |

A managed backup is *listed* when Restic reports the file with the expected size and date. It becomes *verified* only after its contents were read back and hashed.

## Physical drives

On a Mac, volumes are followed through APFS containers and disk images to the device in the I/O registry. On Windows, volumes are followed to disk numbers and their hardware identifiers. Serial numbers that enclosures are known to share are ignored. If that leads to exactly one device, the drive is known. If not (network, RAID, virtual disks), its copies are never counted as being on a separate drive.

Volumes that turn out to share a device are merged, permanently. The mistake to avoid is counting one drive as two.

## Interruptions

- Each job writes its list of files to a `queue` table and records results in small transactions, so a crash costs at most the files in progress.
- A read error is followed by a check that the drive is still there. If it is not, nothing is concluded about any file and the job waits for the drive.
- A volume is recognised by its identifier, so a different drive mounted at the same path is not trusted.
- A file that changes while it is read gets no hash.
- Backups only add snapshots. Backproof never runs `forget`, `prune` or `repair`, so a failed backup leaves earlier ones as they were.
- Restores and tests write to a new folder that carries a marker and is on record. Only such folders are ever cleaned up. Finished files are moved into place with an operation that fails if the name is taken.

## Security notes

- The window can call only Backproof's own commands. It has no file system, shell or network permission, and its content security policy allows no remote content.
- Restic gets the key through its environment, not its command line. Its cache is disabled.
- Stored paths are joined with a check that refuses anything that could leave the chosen folder. Links are not followed.

## Settings worth knowing

`BACKPROOF_DATA_DIR` starts the app with a separate history and a separate keychain entry, for trying things out. `--self-test [file]` runs the installed program end to end in a temporary folder.
