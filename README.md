# Sift

Find any file instantly, see what is filling your disk, and uninstall programs without leaving junk behind. One Windows tool, written in Rust.

Early stage. Windows is the main platform. Search, disk usage and delete also work on Linux, so far only tried on Ubuntu in WSL. There, a full scan skips network drives and other mounts that are not disks; name one to scan it (`sift du /mnt/nas`). The uninstaller is Windows only. See [PLAN.md](PLAN.md).

## Install

Get `sift-<version>-setup.exe` from the [releases](https://github.com/anelkoo/sift/releases). It installs for your user without admin rights and can put the `sift` command on your PATH. The portable zip needs no installation.

The files are not signed, so Windows SmartScreen may warn on the first start. `SHA256SUMS.txt` in each release has the checksums.

## Build

```powershell
cargo build --release
.\target\release\sift-gui.exe             # window
.\target\release\sift.exe                 # terminal UI
```

Run it as administrator for the fast NTFS index (the window has a button for that). Without admin rights Sift walks the folders instead, which is much slower on a full drive.

`installer\build.ps1` builds the installer and the portable zip into `target\installer`. It needs Inno Setup 6 (`winget install JRSoftware.InnoSetup`).

To publish a release, raise `version` in the root `Cargo.toml`, run `cargo build` so `Cargo.lock` follows, and push both to `main`. GitHub Actions tests, builds and publishes it.

## Commands

```powershell
sift find ext:pdf invoice                       # filters: ext: size:>100mb size:<1kb file: folder:
sift du C:\Users --by files -n 50               # or --by items, folders, types
sift delete C:\Temp\old.zip --yes
sift programs zip
sift uninstall "7-Zip 25.01 (x64)" --quiet --yes  # then lists the leftovers
sift leftovers "7-Zip"
```

### Search syntax

Works the same in the window, the terminal UI and `sift find`. Every term must match the name; upper and lower case are the same.

| Type | Finds |
|---|---|
| `report` | names with `report` anywhere |
| `a*x.zip` | names that start with `a` and end with `x.zip` |
| `a?.zip` | `ab.zip`, `a1.zip`: `?` is one character, and the pattern covers the whole name |
| `my_file` | `my_file.txt`, `my-file 2.txt`: `_` is one character too, but the term may sit anywhere in the name |
| `"my file"` | exactly that name, with or without the extension. `*`, `?`, `_` and `!` are plain characters in quotes |
| `*"my file"*` | names with `my file` anywhere |
| `report !old !*.tmp !ext:zip` | `report`, but without everything that matches a term after `!` |

`!` checks the name only: `!node_modules` hides the folder itself, not the files in it. In a shell, put single quotes around the query so the double quotes arrive: `sift find '"my file"'`. Windows PowerShell 5.1 drops them even then; use PowerShell 7.

### For scripts and AI agents

- Every command except `tui` takes `--json`. Sizes are bytes, times are Unix seconds. Errors are `{"error": "..."}`.
- Sift itself never asks questions. Windows can: for admin rights, or when a file does not fit in the Recycle Bin. The exit code is non-zero when something failed.
- `delete`, `uninstall` and `leftovers --remove` only show what they would do until you add `--yes`.
- `find` and `du` read the drive again on every call. `--root <folder>` or `du <folder>` keeps that fast.
- `uninstall --quiet` works for programs with `quiet_supported: true`. `--clean` also removes leftover folders, and those can hold saved games, bookmarks or passwords.

## What Sift does not delete

- Files go to the Recycle Bin (Trash on Linux). Sift tells Windows to ask before it destroys something that does not fit.
- Drive roots, Windows itself, and the top folders of your profile and of installed programs are refused.
- After an uninstall, only folders that carry exactly the program's name are selected for removal. Names shared with another installed program are skipped.
- Registry keys are never selected for you. Before one is removed, it is saved as a `.reg` file in `%LOCALAPPDATA%\Sift\registry-backups`.

## License

MIT
