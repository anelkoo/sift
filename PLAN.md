# Sift: plan

Sift is one Windows tool for three jobs:

1. **Search** file and folder names instantly across all NTFS drives (like Everything).
2. **Disk usage**: see which folders and files take the most space (like TreeSize).
3. **Uninstall** programs and clean up what they leave behind (like Revo Uninstaller).

Written in Rust, open source (MIT).

## Core idea

Jobs 1 and 2 share one index. Sift reads the NTFS Master File Table (MFT) directly instead of walking the directory tree. That gives every file's name, parent and size in seconds, even on drives with millions of files. The USN change journal then keeps the index current without rescanning.

The uninstaller reuses the same index to find leftovers: after an uninstall, Sift searches it for folders and files that still carry the program's name or publisher.

## Architecture

One Cargo workspace:

| Crate | Job |
|---|---|
| `sift-index` | Read the MFT, build the in-memory index, follow the USN journal, compute folder sizes. |
| `sift-search` | Query the index: substring, wildcard, regex, filters (size, date, extension, path). |
| `sift-uninstall` | Read installed programs from the registry, run their uninstallers, find and remove leftovers. |
| `sift-service` | Optional Windows service that holds the index, so the GUI starts without admin rights. |
| `sift-app` | GUI (Tauri 2 or egui, decided in milestone 1) plus a small CLI. |

Key crates: `windows` (Win32 API: volume handles, `FSCTL_ENUM_USN_DATA`, `FSCTL_READ_USN_JOURNAL`, registry), `ntfs` as fallback, `rayon`, `regex`, `serde`.

### Index layout

- One record per MFT entry: file reference number, parent reference, name (interned in one big string buffer), size, allocated size, timestamps, attributes.
- Flat `Vec` sorted by name for search; parent pointers for paths; folder sizes summed bottom-up once after the scan and updated on journal events.
- Target: under 100 bytes per file, so 2 million files fit in about 200 MB of RAM.
- Saved to disk on exit so the next start is instant; replay the USN journal from the saved position.

### Admin rights

Reading the MFT needs admin rights. Two options, decided in milestone 1:
- **A:** Run the GUI elevated (simple, one UAC prompt per start).
- **B:** Small service runs elevated, GUI talks to it over a named pipe (how Everything does it).

Start with A. Move to B in milestone 4.

## Features by milestone

### Milestone 1: index and search (CLI)
- Enumerate MFT on one NTFS volume, build index, print count and time.
- `sift find <pattern>`: substring and wildcard search with full paths.
- Benchmark against `C:`: goal under 5 s for the first scan.
- Fallback for non-NTFS drives (FAT32/exFAT, network): plain directory walk.

### Milestone 2: GUI with search
- Search box with live results (virtualized list, results on each keystroke).
- Columns: name, path, size, modified. Sort by any column.
- Open, open folder, copy path, delete to Recycle Bin.
- Live updates from the USN journal.

### Milestone 3: disk usage view
- Tree view of folders sorted by size, with a bar per row.
- Treemap view (squarified).
- Size vs. allocated size (compressed and sparse files, hard links counted once).
- Top lists: biggest files, biggest folders, by extension.
- Select from the search results: "show this in the disk view".

### Milestone 4: uninstaller
- List installed programs from `HKLM` and `HKCU` `...\Uninstall` (64- and 32-bit views) plus Store apps (`Get-AppxPackage` equivalent through WinRT).
- Show size, publisher, install date, install location.
- Run the program's own uninstaller (`UninstallString`, prefer `QuietUninstallString` only on request).
- Leftover scan after uninstall: install folder, `%AppData%`, `%LocalAppData%`, `%ProgramData%`, registry keys under `Software\<Publisher>` and `Software\<Program>`, Start menu shortcuts, scheduled tasks, services.
- Show leftovers as a checklist, nothing selected by default for registry keys. Delete files to the Recycle Bin. Export a `.reg` backup before deleting registry keys.
- Move the index into the service (option B).

### Milestone 5: polish and release
- Settings: which drives, excluded paths, hotkey to open Sift.
- Tray icon and global hotkey.
- Installer (Inno Setup or MSI via `cargo-wix`) and portable zip.
- GitHub Actions: build, test, release on tag.

## Safety rules

- Deleting files always goes to the Recycle Bin unless the user turns that off.
- The leftover scanner never selects anything under `Windows`, `System32`, `Program Files\Common Files` or a shared publisher folder by default.
- Registry deletes always write a backup first.
- Uninstall runs the vendor uninstaller first; Sift only cleans up after it.

## Open decisions

- GUI: Tauri 2 (web UI, easier to make pretty) or egui (pure Rust, smaller binary, faster lists). Decide after a small prototype of the result list with 1 million rows.
- Index persistence format: custom binary or `rkyv`.
- Search syntax: copy Everything's (`ext:`, `size:>1gb`, `dm:today`) or keep it smaller.

## Not planned

- File content search (maybe later).
- Linux or macOS.
- Registry "cleaning" beyond leftovers of a program the user just uninstalled.
