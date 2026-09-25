# Releasing

1. Set the version in `Cargo.toml` (`workspace.package.version`) and `src-tauri/tauri.conf.json`. They must match.
2. If any dependency changed, run `node scripts/notices.mjs` to rebuild `THIRD-PARTY-NOTICES.txt`.
3. Run the tests in the README and make sure CI is green on `main`.
4. Tag and push: `git tag v0.1.0 && git push origin v0.1.0`.
5. The **Release** workflow builds the installers for Apple silicon, Intel and Windows, runs each program's self-test, and attaches them with SHA-256 checksums to a **draft** release.
6. Install each one by hand, open it, protect a small folder, and run a restore test. Then publish the draft.

If the Mac disk image step fails with "Resource busy", GitHub's machine could not eject a temporary image. Rerun the failed job: `gh run rerun <id> --failed`.

## The website

`docs/index.html` is served at https://hale-backup.vercel.app. Publish a change with `vercel deploy docs --prod --project hale-backup`.

## Updating Restic

Change `VERSION` and the checksums in `scripts/fetch-restic.mjs`, using `SHA256SUMS` from the Restic release after checking its signature. Update `licenses/restic*.txt`, run `cargo test -p hale-core`, and read the release notes for changes to exit codes or `--json` output.

## Signing

Unsigned builds work but trigger warnings. Signing needs paid identities, so it is optional:

- **Mac**: join the Apple Developer Program, create a *Developer ID Application* certificate, and set the `APPLE_*` secrets named in `release.yml`. In `tauri.conf.json`, replace `"signingIdentity": "-"` with your identity. Tauri then signs and notarizes the app.
- **Windows**: set `bundle.windows.certificateThumbprint`, or `signCommand` for a cloud signing service.

Changing the app's identifier or signature later makes macOS ask again before the app may read its keychain entry.

## Changing the name

The name appears in `tauri.conf.json` (`productName`, `identifier`), the interface, the logo, and the folders Hale creates (`Hale - <name>`). Changing the identifier moves the history folder, so do it before the first public release.
