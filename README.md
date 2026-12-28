# Runner

Runner is a Windows desktop utility written in Rust. Preview files taking up disk space, find exact duplicates, and see which apps are using memory and CPU.

Runner starts with a drive list. Scans run in the background, and you can cancel them. Closing the window during a scan asks whether to keep scanning or stop and exit.

## Getting started

If you have a local copy of `Runner.exe`, open it as a standard user. See the [first scan guide](read.md) for a walkthrough that leaves your files untouched.

### Build from source

Use stable Rust with the Windows MSVC toolchain, Visual Studio C++ Build Tools and the Windows SDK. From the project directory, run the following in PowerShell.

```powershell
cargo build --release --locked
.\target\release\runner.exe
```

Cargo also builds a read-only CLI. Run it without arguments to list drives, or pass a drive to print its 20 largest videos.

```powershell
.\target\release\runner-cli.exe
.\target\release\runner-cli.exe E:
```

## Cleaner

Choose a drive, choose a scan, then select **Start scan**. Review names, paths and sizes before acting.

| Scan | What appears | Cleanup behavior |
| --- | --- | --- |
| User temp | Files in `%LOCALAPPDATA%\Temp` | Preselected for permanent deletion |
| Windows temp | Files in `%SystemRoot%\Temp` | Same temp rules, requires administrator rights |
| Recycle Bin | Individual files on the selected drive, excluding folders | Unchecked by default, permanent deletion after confirmation |
| Videos and screenshots | Media filtered by days since last modification, largest first | Open to preview, then select files to recycle |
| Large files | Files at or above the chosen size in MiB | Select files to recycle |
| Duplicates | Common photos, videos, audio, documents and archives with matching sizes and BLAKE3 hashes | Select copies to recycle, leaving one unchecked per group |

**Temp cleanup is permanent.** Both temp scans include only `.tmp`, `.temp`, `.etl` and `.dmp` files at least 24 hours old. **Delete permanently** acts immediately on checked temp files. Review diagnostic logs and dumps before removing them.

Personal files start unchecked. Runner skips failed recycling operations, including when the drive has no usable Recycle Bin. Moving a file to the bin does not immediately free space. Displayed totals are logical file sizes.

### Saved Find results

Videos, Screenshots, Large files and Duplicates remember the latest successful scan for each drive and category until Runner closes. Return with the same filter to reuse it. Selections reset when you leave. A completed cleanup removes recycled paths from every saved list and hides duplicate groups with only one file left. Skipped files stay available for review.

Use **Rescan** after changing filters or adding, restoring, editing or moving files outside Find. Runner checks files again before recycling them.

### Scan and cleanup safeguards

- Personal scans skip Windows, Windows.old, Program Files, Program Files (x86), WindowsApps, ProgramData, AppData, Recovery, System Volume Information and the Recycle Bin. Scans skip folder links and shortcuts.
- Screenshot detection uses English screenshot filenames or a folder named `Screenshots`. Duplicate detection checks only nonempty files with matching sizes. It skips hard-linked files, dotfiles and dot folders, executables, source code, app settings and unsupported file types. Managed directories such as Flutter, Laragon, Drivers, Adobe, GNS3, VirtualBox VMs, Steam and node_modules are excluded. Project markers such as .git, Cargo.toml and package.json exclude the directory and its descendants. All four Find tabs use the same folder and file-type safeguards. They skip recognized app and game paths including App, Games, Riot Games, VALORANT and Audacity, plus Creative Projects, Conformed Files and OBS. Large files only includes common media, documents and archives. Runner rechecks these rules before recycling cached results. Unrecognized folders may still contain important assets, so review paths before recycling.
- For files of at least 1 MiB, Runner samples 8 KiB at the beginning, middle and end to rule out mismatches. It verifies every reported match with full BLAKE3 hashes. Hashing uses two workers. The counter shows bytes read by Runner, which can differ from physical disk traffic.
- Set the duplicate minimum to 0 MiB for all eligible sizes, or increase it to skip small files. Check the paths before recycling. Different projects can require identical files in separate locations.
- Runner rechecks file metadata and exclusive access before cleaning regular files. It reports skipped items and continues. Avoid moving or editing files during cleanup.
- Cancelling cleanup stops further work. It cannot undo completed operations.

## Recover

Open **Recover** to preview the Windows Recycle Bin for the current user across all drives. Choose **Restore all** and confirm to restore the listed files and folders to their original locations. This includes items deleted by other applications. Use **Refresh** to include more recent deletions.

Runner tries the newest entry first for each destination, recreates missing parent folders, and skips existing paths, linked parents and inaccessible destinations. Existing folders are not merged. The report lists skipped entries. Cancellation stops subsequent restores and leaves completed ones in place. The initial Windows bin listing can take time and cancellation takes effect after Windows returns. Permanent deletions cannot be recovered here.

### Clean recovered files

Choose **Recover → Clean recovered files** to compare individual recycled files with existing files at their exact original paths across all drives. This also covers copies recovered outside Runner. The preview starts unchecked. Review paths and sizes, select matches, then confirm **Delete bin copies**. Only the selected Recycle Bin entries are permanently deleted.

Runner compares bytes and records a BLAKE3 fingerprint. Immediately before purging it checks the bin identity, compares both files again and checks the fingerprint against the preview. Missing, inaccessible, changed or linked files, folders, and files with extra or unverifiable data streams are skipped. Files recovered to a different folder are not a match. Refresh to return to the full bin.

## App optimizer

Select **Refresh** for a new CPU and memory snapshot. Expand a group to see individual process IDs. Groups use the executable path when available and otherwise use the process name.

Hover over a name, PID or policy for closing advice. Runner uses local filename hints and executable descriptions. These do not verify the publisher or show whether you have unsaved work.

**Always keep** protects an executable name across sessions. Close actions are limited to same-owner processes in recognized installation paths for Chrome, Edge, Firefox, VLC, Notepad++ and 7-Zip File Manager. Runner rechecks process identity and critical status before acting.

- **Close selected** previews names and PIDs for confirmation and requests normal closure only.
- **Close** on one process can offer a separate force-quit confirmation after four seconds. Save your work first. Forcing an exit can lose data.

## Selection shortcuts

| Action | Files | Apps |
| --- | --- | --- |
| Ctrl + click | Toggle one file | Toggle an eligible group or PID |
| Shift + click | Select a range | Select a range of eligible rows |
| Ctrl + Shift + click | Add a range | Add a range |
| Ctrl + A | Select all eligible results, including offscreen files | Disabled |
| Escape during scan exit prompt | Keep scanning | — |

## Development

```powershell
cargo fmt --check
cargo clippy --release --all-targets -- -D warnings
cargo test --release --locked
```

Tests use disposable files and read-only process inspection. They do not empty the real Recycle Bin or close running apps.

| Source | Responsibility |
| --- | --- |
| [scan.rs](src/scan.rs) and [rules.rs](src/rules.rs) | Drive discovery, file filters and duplicate hashing |
| [recover.rs](src/recover.rs) | Recycle Bin preview and restoration |\n| [clean.rs](src/clean.rs) | File revalidation, recycling and permanent cleanup |
| [apps.rs](src/apps.rs) and [guide.rs](src/guide.rs) | Process inspection, closing restrictions and hover guidance |
| [ui.rs](src/ui.rs) | Desktop interface, selection and background jobs |
| [cli.rs](src/cli.rs) | Read-only command line |

Keep `Cargo.lock` in version control for reproducible dependency versions. Build outputs and local executable copies are ignored.

