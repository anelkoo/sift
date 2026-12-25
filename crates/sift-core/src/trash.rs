//! Delete to the Recycle Bin (Windows) or the freedesktop Trash (Linux).

use std::path::{Path, PathBuf};

/// Move one file or folder to the Recycle Bin / Trash.
pub fn delete(path: &Path) -> Result<(), String> {
    let path = check_deletable(path)?;
    recycle(&path)?;
    // The shell can report success without having done the job.
    if path.symlink_metadata().is_ok() {
        return Err("still there after the delete".into());
    }
    Ok(())
}

/// The resolved path if Sift may delete it, else the reason why not.
/// Every delete goes through here.
pub fn check_deletable(path: &Path) -> Result<PathBuf, String> {
    // The shell expands wildcards, and a NUL would cut the path short.
    if path.to_string_lossy().contains(if cfg!(windows) { &['*', '?', '\0'][..] } else { &['\0'][..] }) {
        return Err("wildcards are not allowed, name one file or folder".into());
    }
    let abs = std::path::absolute(path).map_err(|e| e.to_string())?;
    // Windows drops trailing dots and spaces, which would hit a different file.
    if path.file_name().is_some_and(|n| abs.file_name() != Some(n)) {
        return Err("this name cannot be deleted safely (trailing dot or space)".into());
    }
    let meta = abs.symlink_metadata().map_err(|e| e.to_string())?;
    // Resolve short names and links in the folders above, but never follow the item itself.
    let real = match (meta.is_symlink(), abs.parent(), abs.file_name()) {
        (true, Some(dir), Some(name)) => dir.canonicalize().map(|d| d.join(name)),
        _ => abs.canonicalize(),
    }
    .map_err(|e| e.to_string())?;
    let real = plain(&real)?;
    if is_protected(&real) {
        return Err("protected: the system or your profile needs this".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let above = real.parent().and_then(|d| d.metadata().ok());
        if !meta.is_symlink() && above.is_some_and(|a| a.dev() != meta.dev()) {
            return Err("protected: a drive is mounted here".into());
        }
    }
    Ok(real)
}

/// `\\?\C:\x` → `C:\x`. Network paths have no Recycle Bin, so they are refused.
fn plain(p: &Path) -> Result<PathBuf, String> {
    let s = p.to_string_lossy();
    if !cfg!(windows) {
        return Ok(p.to_path_buf());
    }
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    if s.as_bytes().get(1) != Some(&b':') {
        return Err("not on a local drive, so there is no Recycle Bin for it".into());
    }
    Ok(PathBuf::from(s))
}

fn is_protected(p: &Path) -> bool {
    if p.parent().is_none() {
        return true;
    }
    let (keep, sealed) = protected_dirs();
    // `keep` folders and everything above them stay; nothing inside `sealed` may go either.
    keep.iter().chain(&sealed).any(|k| is_inside(k, p)) || sealed.iter().any(|s| is_inside(p, s))
}

/// `p` is `dir` or lies below it. Ignores case on Windows.
pub(crate) fn is_inside(p: &Path, dir: &Path) -> bool {
    if cfg!(windows) {
        let low = |p: &Path| PathBuf::from(p.to_string_lossy().to_lowercase());
        low(p).starts_with(low(dir))
    } else {
        p.starts_with(dir)
    }
}

#[cfg(windows)]
fn protected_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    let mut keep: Vec<PathBuf> = [
        "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "CommonProgramFiles", "CommonProgramFiles(x86)",
        "CommonProgramW6432", "ProgramData", "PUBLIC", "USERPROFILE", "APPDATA", "LOCALAPPDATA", "TEMP",
    ]
    .iter()
    .filter_map(|k| env(k))
    .collect();
    if let Some(home) = env("USERPROFILE") {
        let own = ["Desktop", "Documents", "Downloads", "Pictures", "Music", "Videos", "OneDrive", r"AppData\LocalLow"];
        keep.extend(own.iter().map(|d| home.join(d)));
    }
    for base in ["APPDATA", "ProgramData"].iter().filter_map(|k| env(k)) {
        keep.push(base.join(r"Microsoft\Windows\Start Menu\Programs\Startup"));
    }
    if let Some(local) = env("LOCALAPPDATA") {
        keep.extend(["Programs", "Packages", r"Microsoft\Windows"].iter().map(|d| local.join(d)));
    }
    let windows = env("SystemRoot").unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
    let drive = windows.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut sealed: Vec<PathBuf> =
        ["Boot", "EFI", "Recovery", "System Volume Information", "$Recycle.Bin"].iter().map(|d| drive.join(d)).collect();
    sealed.push(windows);
    (keep, sealed)
}

#[cfg(not(windows))]
fn protected_dirs() -> (Vec<PathBuf>, Vec<PathBuf>) {
    let mut keep: Vec<PathBuf> = ["/home", "/opt", "/var", "/tmp", "/mnt", "/media", "/srv"].iter().map(PathBuf::from).collect();
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        keep.extend([".config", ".local/share", ".cache"].iter().map(|d| home.join(d)));
        keep.push(home);
    }
    let sealed = ["/usr", "/bin", "/sbin", "/lib", "/lib64", "/boot", "/etc", "/var/lib", "/snap", "/proc", "/sys", "/dev", "/run", "/System"];
    (keep, sealed.iter().map(PathBuf::from).collect())
}

#[cfg(windows)]
fn recycle(path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::*;
    // pFrom is a list: each entry ends with a NUL, the list with a second one.
    let from: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect();
    // shortcut: SHFileOperationW stops at MAX_PATH, switch to IFileOperation if long paths matter.
    if from.len() > 260 {
        return Err("path is too long for the Recycle Bin (260 characters)".into());
    }
    let mut op: SHFILEOPSTRUCTW = unsafe { std::mem::zeroed() };
    op.wFunc = FO_DELETE as _;
    op.pFrom = from.as_ptr();
    // WANTNUKEWARNING: Windows asks before it destroys something that does not fit in the bin.
    op.fFlags = (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_NOERRORUI | FOF_SILENT | FOF_WANTNUKEWARNING) as u16;
    let code = unsafe { SHFileOperationW(&mut op) };
    match code {
        0 if op.fAnyOperationsAborted == 0 => Ok(()),
        0 | 0x4C7 => Err("cancelled".into()),
        5 | 0x78 => Err("access denied (try Sift as administrator)".into()),
        0x20 => Err("in use by another program".into()),
        c => Err(format!("Windows could not move it to the Recycle Bin (code {c:#x}); it may be in use or need admin rights")),
    }
}

#[cfg(not(windows))]
fn recycle(path: &Path) -> Result<(), String> {
    let out = std::process::Command::new("gio")
        .args(["trash", "--"])
        .arg(path)
        .output()
        .map_err(|e| format!("could not run `gio trash`: {e}"))?;
    if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).trim().to_string()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(windows)]
    fn guard_refuses_system_paths() {
        let env = |k: &str| PathBuf::from(std::env::var_os(k).unwrap());
        let win = env("SystemRoot");
        for p in [
            PathBuf::from(r"C:\"),
            win.clone(),
            win.join("System32"),
            win.join(r"..\WINDOWS\system32\notepad.exe"),
            env("ProgramFiles"),
            env("USERPROFILE"),
            env("USERPROFILE").join(r"AppData"),
            env("APPDATA"),
            env("LOCALAPPDATA"),
            PathBuf::from(r"C:\Users"),
            PathBuf::from(r"C:\Users\*"),
        ] {
            assert!(check_deletable(&p).is_err(), "{} must be refused", p.display());
        }
    }

    #[test]
    fn guard_allows_own_file_and_keeps_similar_names() {
        let dir = std::env::temp_dir().join(format!("sift-guard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"1").unwrap();
        assert!(check_deletable(&dir.join("a.txt")).is_ok());
        assert!(check_deletable(&dir.join("missing.txt")).is_err());
        #[cfg(windows)]
        assert!(check_deletable(&dir.join("a.txt.")).is_err());
        assert!(!is_inside(Path::new("/x/Windows.old"), Path::new("/x/Windows")));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
