# Sift: plan

Sift is one Windows tool for three jobs:

1. **Search** file and folder names instantly across all NTFS drives (like Everything).
2. **Disk usage**: see which folders and files take the most space (like TreeSize).
3. **Uninstall** programs and clean up what they leave behind (like Revo Uninstaller).

Written in Rust, open source (MIT). Two front ends: a GUI and a TUI (terminal UI), both on the same core.

**Platforms:** Windows and Linux, both fully supported: every feature in this plan works on both. macOS comes later (not before Linux is done). The core already compiles on Unix (a plain directory walk instead of the MFT), and Linux is built in CI and was tried in WSL. Per-OS parts:

| Part | Windows | Linux |
|---|---|---|
| Index | MFT + USN journal | directory walk + `inotify` (or `fanotify`) for live updates |
| Roots | drive letters | mount points from `/proc/self/mountinfo`, skipping pseudo filesystems |
| Admin rights | needed for the MFT | not needed; unreadable folders are skipped |
| Uninstaller | registry, Store apps | `dpkg`/`apt`, `rpm`/`dnf`, `pacman`, Flatpak, Snap, AppImage |
| Leftovers | AppData, registry, tasks | `~/.config`, `~/.local/share`, `~/.cache`, `/etc`, systemd units, `.desktop` files |
| Delete | Recycle Bin | freedesktop Trash |
| Reveal | Explorer | file manager over D-Bus, else `xdg-open` on the folder |
| Release | installer, zip | `.deb`, `.rpm`, AppImage, tarball |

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
| `sift` | CLI and TUI (ratatui). |
| `sift-gui` | GUI (egui/eframe). |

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

### Milestone 1: index, search, CLI and TUI (started)
- [x] Enumerate MFT on NTFS volumes (`FSCTL_ENUM_USN_DATA`), build index.
- [x] Fallback for non-NTFS drives, folders, and runs without admin rights: parallel directory walk (`jwalk`).
- [x] `sift find <terms>`: substring and wildcard search with full paths. `sift stats`: counts and timing.
- [x] TUI (`sift` or `sift tui`, ratatui): live search, arrow keys, Enter shows the file in Explorer.
- [x] Benchmark the MFT path on `C:` as admin: 3.19 million entries in 4.29 s (goal: under 5 s). The walk fallback took 321 s for 3.4 million entries.
- [x] Faster walk fallback: own parallel walk (rayon + `read_dir`), sizes from the directory listing, no extra `stat` per file. `C:` went from 321 s to 54 s, `Documents` from 30 s to 0.5 s.
- [x] CI on Windows and Ubuntu (build, test, clippy).
- [x] Linux roots from `/proc/self/mountinfo` (disk filesystems only, nested mounts walked once); reveal through the FileManager1 D-Bus call.
- [x] Run on Ubuntu in WSL: CLI, TUI, window on X11, delete to the Trash.
- [ ] Real run on a Linux desktop (showing a file in the file manager, Wayland).
- [x] MFT scan reads size and modified time from `$MFT` records (code and parser tests done).
- [ ] Run `sift stats` as admin on `C:` and check that most files have a size; compare the time with the 4.29 s from before.
- [ ] Find out why the walk sees about 3.43 million entries on `C:` and the MFT about 3.19 million.

Current layout: `crates/sift-core` (index and search) and `crates/sift` (CLI + TUI binary). The split into more crates below happens when the code needs it.

### Milestone 2: GUI with search (prototype done)
- [x] Search box with live results (virtualized list, results on each keystroke).
- [x] Keyboard: arrows and Page Up/Down move, Enter or double-click shows the file in Explorer, Esc clears.
- [x] Run the search off the UI thread (search thread, newest query wins, stale results dropped).
- [ ] GUI on Linux: X11 and Wayland, check scaling and fonts.
- [x] Columns: name, path, size, modified. Click a header to sort: ascending, descending, back to relevance.
- [x] Open, show in Explorer, copy path, delete to Recycle Bin / freedesktop Trash (buttons, right-click menu, Delete key). Ctrl and Shift select several rows.
- [x] Filters in the query (`ext:`, `size:`, `file:`, `folder:`) and as buttons.
- [x] `--json` for all commands; destructive ones need `--yes`.
- Live updates: USN journal on Windows, `inotify` on Linux.

### Milestone 3: disk usage view
- [x] Tree view of folders sorted by size, with a bar per row (tab "Disk usage"; click opens a folder, double-click shows it in the file manager). Folder sizes are summed once after the scan.
- Treemap view (squarified).
- Size vs. allocated size (compressed and sparse files, hard links counted once).
- [x] Top lists: largest files, largest folders (own files only, subfolders not counted), file types by size and count. Top 1000 each.
- Select from the search results: "show this in the disk view".

### Milestone 4: uninstaller

Same UI on both systems, one backend per OS behind a shared trait.

**Linux backend**
- List installed packages from `dpkg`, `rpm`, `pacman`, Flatpak, Snap, plus AppImages and `.desktop` entries.
- Remove through the package manager (`pkexec` for the privilege prompt), including its config purge option.
- Leftover scan after removal: `~/.config`, `~/.local/share`, `~/.cache`, `~/.var/app` (Flatpak), `/etc`, `/opt`, systemd units, autostart and `.desktop` files, cron jobs.
- Same safety rules: nothing under `/usr`, `/bin`, `/lib`, `/boot` selected by default; deletes go to the Trash.

**Windows backend**
- [x] List installed programs from `HKLM` and `HKCU` `...\Uninstall` (64- and 32-bit views), with icons.
- Store apps (`Get-AppxPackage` equivalent through WinRT).
- [x] Show size, publisher, install date, install location.
- [x] Run the program's own uninstaller (`UninstallString`, prefer `QuietUninstallString` only on request).
- [x] Leftover scan after uninstall: install folder, `%AppData%`, `%LocalAppData%`, `%ProgramData%`, registry keys under `Software\<Publisher>` and `Software\<Program>`, Start menu shortcuts.
- Leftover scan: scheduled tasks, services, autostart entries.
- [x] Show leftovers as a checklist, nothing selected by default for registry keys. Delete files to the Recycle Bin. Export a `.reg` backup before deleting registry keys.
- Move the index into the service (option B).

### Milestone 5: polish and release
- Settings: which drives, excluded paths, hotkey to open Sift.
- Tray icon and global hotkey.
- [x] Windows: installer (Inno Setup) and portable zip.
- Linux: `.deb`, `.rpm`, AppImage and tarball.
- [x] GitHub Actions: build and test on Windows and Ubuntu, Windows release for every new version on `main`.

## Safety rules

- Deleting files always goes to the Recycle Bin unless the user turns that off.
- The leftover scanner never selects anything under `Windows`, `System32`, `Program Files\Common Files` or a shared publisher folder by default.
- Registry deletes always write a backup first.
- Uninstall runs the vendor uninstaller first; Sift only cleans up after it.

## Open decisions

- ~~GUI: Tauri 2 or egui.~~ **Decided: egui** (`crates/sift-gui`). The prototype shows 2.7 million results for `.` with 43 ms per search and 0.3 ms per frame while paging, because `ScrollArea::show_rows` only lays out the visible rows. Tauri was not prototyped: it would need a JS virtual list and an IPC call for every visible page, for no gain on this job.
- Index persistence format: custom binary or `rkyv`.
- Search syntax: `ext:` and `size:` follow Everything. Open: dates (`dm:today`) and paths.

## Not planned

- File content search (maybe later).
- macOS (later, after Linux).
- Registry "cleaning" beyond leftovers of a program the user just uninstalled.
