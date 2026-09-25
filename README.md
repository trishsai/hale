<img src="assets/icon.svg" width="72" alt="">

# Hale

**If a drive failed today, which of your files could you actually get back?**

Hale is a desktop app for Mac and Windows that answers that question with evidence. It reads your files and their copies, compares them, and practises restoring them. Everything happens on your computer: no account, no cloud service, no subscription.

![The first screen: if Macintosh HD failed today, you could get back 433 of 435 files](docs/images/overview.png)

> **Status: early (0.1).** The Mac app has been built and tested on one Apple silicon Mac. The Intel Mac app has only been tested on GitHub's Macs. The Windows app has only run on GitHub's Windows machines: the engine tests pass there, and the installed app passes its self-test and [opens its window](docs/images/windows-first-launch.png). Nobody has used either of those by hand yet. None of them is signed. See [Limitations](#limitations).

## Three different claims

Most tools show one green tick. Hale keeps these apart, everywhere:

| | What it means |
| --- | --- |
| **Backed up** | A copy is listed somewhere. Nobody has looked inside it. |
| **Verified** | The copy was read from start to end and is identical to the original. |
| **Restore tested** | The file was really brought back from the copy, compared, and cleaned up again. |

Two copies on two partitions of one drive are still one drive, so they count as one point of failure. When Hale cannot tell which physical drive something is on, it says so and does not count it.

## What it does

- **Watches folders you choose**, and the copies you already have. Your own folders and copies are only ever read.
- **Makes managed backups** if you want them: encrypted, versioned, and stored in a standard [Restic](https://restic.net) repository that Restic can open without Hale.
- **Finds silent damage.** Contents are fingerprinted with BLAKE3. If a file's contents change while its date and size do not, that is reported as probable damage, not as an edit.
- **Says "undetermined"** when two copies disagree and nothing on record shows which is right. It never guesses and never overwrites one with the other.
- **Runs restore tests** on a schedule or on request, with a mix of recent, old and long-untested files, and lists exactly which files were tried.
- **Helps you recover.** For each file you see every version, the drive it is on, its dates and hashes, and which one has the best evidence. Restored files are checked before they are put in place, and never replace anything.
- **Copes with real life**: unplugged drives, sleep, crashes, full disks, files in use, permission errors, and Unicode or case differences between systems. Work continues where it stopped.
- **Exports a report** you can read without the app: a summary, a list of every file, the history, and a [manifest](docs/MANIFEST.md) that `b3sum --check` understands.

![A damaged copy: the file, its original and two copies, and which one to restore from](docs/images/damaged-copy.png)

<details><summary>More screenshots</summary>

![Restore tests, with what was tried and when](docs/images/restore-tests.png)
![The first screen in dark mode](docs/images/overview-dark.png)

These show the packaged Mac app with made-up files, one of them damaged on purpose. The two backup volumes are disk images on one external SSD, which is why they appear as one drive.
</details>

## Install

Download an installer from the [latest release](https://github.com/trishsai/hale/releases/latest), or build it yourself (below). The installers are not signed, so both systems warn at first launch. Each one comes with a SHA-256 checksum.

- **Mac** (13.3 or later): open the DMG and drag Hale to Applications. Because the app is not notarized, macOS blocks the first launch. Allow it in System Settings → Privacy & Security.
- **Windows** (10 or 11, 64-bit): run the installer. SmartScreen will warn that the publisher is unknown. The app needs Microsoft's WebView2, which Windows 11 includes. If it is missing, the installer downloads it from Microsoft; after that, Hale works offline.

Any build can prove itself on your machine, using temporary files only:

```sh
/Applications/Hale.app/Contents/MacOS/hale --self-test
```

## How it compares

These are good tools, and Hale is built on the first one.

| | What it is for | What Hale adds |
| --- | --- | --- |
| [Restic](https://github.com/restic/restic) | Fast, encrypted, deduplicated backups from the command line, with its own integrity checks and restores. | A window, a per-file record of what was verified and when, the "what if this drive failed" view, scheduled restore tests, and the same view of copies Restic did not make. |
| [Fixity Pro](https://www.fixitypro.com/) | Scheduled fixity checks for archives: which files were changed, added, removed, moved or renamed, with emailed reports. | Comparing a folder with its copies, physical drives, backups, and recovery. |
| [FreeFileSync](https://freefilesync.org) | Comparing and synchronising folders, including by content, with versioning of replaced files. | A memory of what each file should contain, so damage can be told from an edit, and restore tests. Hale does not sync. |

If you need syncing, emailed fixity reports, or cloud destinations, those tools do things Hale does not.

## Privacy

- Hale makes no network connections. There is no telemetry, update check or crash reporting.
- It reads only the folders you select, and does not follow links out of them.
- Its history (paths, sizes, dates, hashes) is a SQLite file in your user profile. It is not encrypted, so anyone who can read your profile can read the file names.
- The recovery key for managed backups is kept in the macOS Keychain or Windows Credential Manager, never in the database, logs or reports. Without your own copy of that key, a backup cannot be opened on another computer.

## Limitations

- **It cannot see the past.** The first check records files as they are. Damage that happened before that is invisible unless a copy disagrees.
- **A restore test is a sample.** It says nothing about files it did not try.
- **Schedules run only while the app is open.** On a Mac, closing the window keeps it running; quitting does not. Missed work runs at the next launch.
- **Heavy work waits on battery** unless you allow it.
- **Verified means "when last read".** On Windows, a file read moments ago may be served from memory instead of the drive.
- **Pausing** loses progress within the file being read. Restic may re-read some data after an interrupted backup.
- **Old backups are never deleted**, so a managed backup only grows. Prune it with Restic if you need the space.
- **Network drives, RAID sets and some USB enclosures** cannot be tied to one physical drive, so they never count as separate.
- **Metadata**: contents, names and dates are checked. Permissions, tags and extended attributes are not.
- **Not tested at 8 TB.** The largest runs so far were 100,000 small files and 8 GiB of large ones (below).
- Linux is not supported.

### Measured, once, on one machine

MacBook with an M2 and internal SSD, on battery, no speed limit. An external hard disk will be limited by the disk.

| | First check | Checking again, nothing changed | Reading everything again |
| --- | --- | --- | --- |
| 100,000 files of 4 to 7 KB | 30 s | 2.1 s | 17 s |
| 8 files, 8 GiB | 14 s | under 0.1 s | 19 s |

The engine used about 40 MB of memory, and its history took 54 MB on disk.

## Build and test

You need a current stable [Rust](https://rustup.rs), [Node.js](https://nodejs.org) 22.12 or later, and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your system.

```sh
node scripts/fetch-restic.mjs      # downloads Restic 0.20.0 and checks its SHA-256
npm --prefix ui ci
npx --prefix ui tauri build        # installers land in target/release/bundle
```

```sh
cargo test -p hale-core       # rules, scans, backups, restores, crashes, unplugged drives
npm --prefix ui test               # wording and number formats

cargo build -p dev-bridge && npm --prefix ui run build:bridge
npm --prefix ui run e2e            # the real interface and engine in Chromium and WebKit (Mac)
```

Every test makes its own files, damages them on purpose where needed, and removes them. If your checkout is on an exFAT drive, build from the mirror that `scripts/sync-mirror.sh` makes, because exFAT has no symlinks.

The one-page site is [docs/index.html](docs/index.html), ready for GitHub Pages.

[Architecture](docs/ARCHITECTURE.md) · [Manifest format](docs/MANIFEST.md) · [Releasing](docs/RELEASING.md)

## License

[MIT](LICENSE). Hale ships Restic (BSD 2-Clause); every bundled licence is in [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt).

*Hale* is an old word for healthy and whole. The name is shared with unrelated software, including the [hale»studio](https://github.com/halestudio/hale) data tool. This project is not connected to any of it.
