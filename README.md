# Sift

Find any file instantly, see what is filling your disk, and uninstall programs without leaving junk behind. One Windows tool, written in Rust.

Early stage, Windows only for now. Search works from the command line and a terminal UI; the GUI, disk usage view and uninstaller are planned. See [PLAN.md](PLAN.md).

```powershell
cargo build --release
.\target\release\sift.exe                 # terminal UI
.\target\release\sift.exe find "*.pdf" invoice
.\target\release\sift.exe stats
```

Run it as administrator for the fast NTFS index. Without admin rights Sift walks the folders instead, which is much slower on a full drive.

## License

MIT
