use super::{Kind, Leftover, Program};
use crate::trash::{check_deletable, is_inside};
use std::path::{Path, PathBuf};
use std::time::Duration;
use winreg::RegKey;
use winreg::enums::{HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE};

const UNINSTALL: &str = r"Microsoft\Windows\CurrentVersion\Uninstall";
const SOFTWARE: [&str; 3] = [r"HKLM\SOFTWARE", r"HKLM\SOFTWARE\WOW6432Node", r"HKCU\Software"];

/// Folder and key names that belong to Windows or to many programs at once.
const SHARED: [&str; 14] = [
    "microsoft", "windows", "commonfiles", "packages", "temp", "programs", "classes", "policies", "clients",
    "wow6432node", "wow64node", "registeredapplications", "startup", "packagecache",
];

fn hive(id: &str) -> Option<(RegKey, &str)> {
    let (hive, sub) = id.split_once('\\')?;
    let h = match hive {
        "HKLM" => HKEY_LOCAL_MACHINE,
        "HKCU" => HKEY_CURRENT_USER,
        _ => return None,
    };
    Some((RegKey::predef(h), sub))
}

pub(super) fn open(id: &str) -> Option<RegKey> {
    let (root, sub) = hive(id)?;
    root.open_subkey(sub).ok()
}

/// Whether the key is still there. Only "not found" counts as gone.
fn exists(id: &str) -> bool {
    hive(id).is_some_and(|(root, sub)| match root.open_subkey(sub) {
        Ok(_) => true,
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    })
}

/// Everything Windows lists under "Installed apps", without Store apps and updates.
pub fn list() -> Result<Vec<Program>, String> {
    let mut all = Vec::new();
    for base in SOFTWARE {
        let base = format!(r"{base}\{UNINSTALL}");
        let Some(key) = open(&base) else { continue };
        for sub in key.enum_keys().flatten() {
            let Ok(k) = key.open_subkey(&sub) else { continue };
            all.extend(read(format!(r"{base}\{sub}"), &k));
        }
    }
    all.sort_by_key(|p| p.name.to_lowercase());
    Ok(all)
}

fn read(id: String, k: &RegKey) -> Option<Program> {
    let text = |name: &str| k.get_value::<String, _>(name).unwrap_or_default().trim_matches(['\0', ' ']).to_string();
    let name = text("DisplayName");
    let uninstall = text("UninstallString");
    let hidden = k.get_value::<u32, _>("SystemComponent").unwrap_or(0) == 1 || !text("ParentKeyName").is_empty();
    if name.is_empty() || uninstall.is_empty() || hidden {
        return None;
    }
    let date = text("InstallDate");
    // Some installers write the day first, which would show a month 40.
    let valid = date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) && ("01"..="12").contains(&&date[4..6]);
    let installed = if valid {
        format!("{}-{}-{}", &date[..4], &date[4..6], &date[6..])
    } else {
        String::new()
    };
    let location = PathBuf::from(expand(text("InstallLocation").trim_matches('"')));
    let exe = PathBuf::from(split_command(&expand(&uninstall)).0);
    Some(Program {
        id,
        name,
        version: text("DisplayVersion"),
        publisher: text("Publisher"),
        location: location.is_absolute().then_some(location),
        size: k.get_value::<u32, _>("EstimatedSize").unwrap_or(0) as u64 * 1024,
        installed,
        // An unplugged drive or a path that could not be split does not count as missing.
        broken: exe.extension().is_some()
            && exe.ancestors().last().is_some_and(|drive| drive.is_absolute() && drive.exists())
            && !exe.exists(),
        uninstall,
        icon: text("DisplayIcon"),
        quiet: Some(text("QuietUninstallString")).filter(|s| !s.is_empty()),
    })
}

/// Replace `%NAME%` with the environment variable. Unknown names stay as they are.
pub(super) fn expand(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some((before, tail)) = rest.split_once('%') {
        out.push_str(before);
        match tail.split_once('%').and_then(|(name, after)| Some((std::env::var(name).ok()?, after))) {
            Some((value, after)) => {
                out.push_str(&value);
                rest = after;
            }
            None => {
                out.push('%');
                rest = tail;
            }
        }
    }
    out + rest
}

/// Split an uninstall command into program and arguments. Many entries have
/// spaces in the path but no quotes, so the first cut that is a real file wins.
pub(super) fn split_command(cmd: &str) -> (String, String) {
    let cmd = cmd.trim();
    if let Some((exe, args)) = cmd.strip_prefix('"').and_then(|r| r.split_once('"')) {
        return (exe.to_string(), args.trim().to_string());
    }
    let low = cmd.to_ascii_lowercase();
    let mut cuts: Vec<usize> = [".exe", ".bat", ".cmd"]
        .iter()
        .flat_map(|ext| low.match_indices(ext).map(|(i, e)| i + e.len()))
        .filter(|&i| i == cmd.len() || cmd[i..].starts_with(' '))
        .collect();
    cuts.sort();
    let cut = cuts.iter().find(|&&i| Path::new(&cmd[..i]).is_file()).or(cuts.first()).copied();
    let cut = cut.or_else(|| cmd.find(' ')).unwrap_or(cmd.len());
    (cmd[..cut].to_string(), cmd[cut..].trim().to_string())
}

/// The command to start, as program and arguments.
fn command(p: &Program, quiet: bool) -> Result<(String, String), String> {
    let (exe, mut args) = split_command(&expand(&p.uninstall));
    if Path::new(&exe).file_stem().is_some_and(|s| s.eq_ignore_ascii_case("msiexec")) {
        // Many entries say /I, which opens the repair dialog.
        if let Some(i) = args.to_ascii_lowercase().find("/i{").or(args.to_ascii_lowercase().find("/i {")) {
            args.replace_range(i..i + 2, "/X");
        }
        if quiet {
            args.push_str(" /quiet /norestart");
        }
        return Ok((exe, args));
    }
    match (quiet, &p.quiet) {
        (false, _) => Ok((exe, args)),
        (true, Some(q)) => Ok(split_command(&expand(q))),
        (true, None) => Err("this program has no quiet uninstaller; run it without --quiet and click through its window".into()),
    }
}

/// Run the program's own uninstaller and wait until its registry entry is gone.
/// `keep_waiting` is asked a few times per second and gets whether the started
/// process has ended (many uninstallers go on in a copy of themselves).
/// Returns false if the entry is still there when the waiting stops.
pub fn uninstall(p: &Program, quiet: bool, mut keep_waiting: impl FnMut(bool) -> bool) -> Result<bool, String> {
    if p.broken {
        return Err("its uninstaller is missing; scan for leftovers instead".into());
    }
    let (exe, args) = command(p, quiet)?;
    let process = crate::shell_execute(&exe, &args, None)?;
    loop {
        let ended = process.wait(Duration::from_millis(300));
        if ended && !exists(&p.id) {
            // The copy may still be deleting its last files.
            std::thread::sleep(Duration::from_secs(2));
            return Ok(true);
        }
        if !keep_waiting(ended) {
            return Ok(!exists(&p.id));
        }
        if ended {
            std::thread::sleep(Duration::from_millis(300));
        }
    }
}

/// Lowercase letters and digits only: `7-Zip` → `7zip`.
fn squash(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Names a program's folders and keys may have.
#[derive(Default)]
struct Names {
    full: Vec<String>,
    /// The name without the publisher: `Firefox` for `Mozilla Firefox`.
    short: Vec<String>,
    publisher: Vec<String>,
}

impl Names {
    fn of(p: &Program) -> Names {
        let mut plain = String::new();
        let mut depth = 0;
        for c in p.name.chars() {
            match c {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ if depth <= 0 => plain.push(c),
                _ => {}
            }
        }
        // `24.08` and `v1.2` go, a lone `4` stays: Fallout 4 is not Fallout 3.
        let is_version = |w: &str| {
            let d = w.trim_start_matches(['v', 'V']);
            d.contains('.') && d.chars().all(|c| c.is_ascii_digit() || c == '.')
        };
        let words: Vec<&str> = plain.split_whitespace().collect();
        let mut bare: Vec<&str> = words.iter().copied().filter(|w| !is_version(w)).collect();
        if bare.len() < words.len() {
            bare.retain(|w| !w.eq_ignore_ascii_case("version"));
        }
        const LEGAL: [&str; 11] =
            ["inc", "llc", "ltd", "gmbh", "corporation", "corp", "co", "limited", "company", "sa", "ag"];
        let maker: Vec<String> =
            p.publisher.split([' ', ',']).map(squash).filter(|w| !w.is_empty() && !LEGAL.contains(&w.as_str())).collect();
        let own = bare.iter().skip_while(|w| maker.contains(&squash(w))).copied().collect::<Vec<_>>();
        let clean = |mut v: Vec<String>| {
            v.retain(|s| s.chars().count() >= 3 && !SHARED.contains(&s.as_str()));
            v.sort();
            v.dedup();
            v
        };
        let full = clean(vec![squash(&words.concat()), squash(&bare.concat())]);
        let mut short = clean(vec![squash(&own.concat())]);
        short.retain(|s| !full.contains(s));
        Names { full, short, publisher: clean(vec![maker.concat(), maker.first().cloned().unwrap_or_default()]) }
    }

    /// Drop every name another installed program could claim too.
    fn without(mut self, others: &[Names]) -> Names {
        let taken = |s: &String| others.iter().any(|o| [&o.full, &o.short, &o.publisher].iter().any(|v| v.contains(s)));
        self.full.retain(|s| !taken(s));
        self.short.retain(|s| !taken(s));
        self
    }

    /// Matches among `list`ed names in a shared parent, looking one level into
    /// the publisher's folder. Returns the path and whether the match is certain.
    fn matches(&self, parent: &str, list: &dyn Fn(&str) -> Vec<String>) -> Vec<(String, bool)> {
        let name = |n: &str| squash(n.strip_suffix(".lnk").unwrap_or(n));
        let mut out = Vec::new();
        for entry in list(parent) {
            let n = name(&entry);
            let path = format!(r"{parent}\{entry}");
            if self.full.contains(&n) {
                out.push((path, true));
            } else if self.short.contains(&n) {
                out.push((path, false));
            } else if self.publisher.contains(&n) {
                for sub in list(&path) {
                    let s = name(&sub);
                    if self.full.contains(&s) || self.short.contains(&s) {
                        out.push((format!(r"{path}\{sub}"), true));
                    }
                }
            }
        }
        out
    }
}

/// What `p` left behind. Refuses while the program is still installed, because
/// its live files would look the same.
pub fn leftovers(p: &Program) -> Result<Vec<Leftover>, String> {
    if exists(&p.id) && !p.broken {
        return Err("still installed; uninstall it first".into());
    }
    let others: Vec<Program> = list()?.into_iter().filter(|o| o.id != p.id).collect();
    let names = Names::of(p).without(&others.iter().map(Names::of).collect::<Vec<_>>());

    let mut found: Vec<(PathBuf, bool)> = Vec::new();
    if let Some(dir) = &p.location {
        let n = dir.file_name().map(|n| squash(&n.to_string_lossy())).unwrap_or_default();
        found.push((dir.clone(), names.full.contains(&n) || names.short.contains(&n)));
    }
    let mut look = |roots: Vec<String>, list: &dyn Fn(&str) -> Vec<String>| {
        for root in roots {
            found.extend(names.matches(&root, list).into_iter().map(|(p, sure)| (PathBuf::from(p), sure)));
        }
    };
    look(file_roots(), &entries);
    look(desktops(), &shortcuts);
    let mut out: Vec<Leftover> = Vec::new();
    // Parents first, so what lies inside an accepted folder is not listed twice.
    let mut clean: Vec<(PathBuf, bool)> =
        found.into_iter().filter_map(|(path, sure)| Some((check_deletable(&path).ok()?, sure))).collect();
    clean.sort_by_key(|(p, _)| p.as_os_str().len());
    for (path, sure) in clean {
        let used = others.iter().filter_map(|o| o.location.as_deref()).any(|l| is_inside(l, &path) || is_inside(&path, l));
        if used || out.iter().any(|l| is_inside(&path, Path::new(&l.path))) {
            continue;
        }
        let Ok(meta) = path.symlink_metadata() else { continue };
        let (kind, size) = if meta.is_dir() {
            (Kind::Folder, crate::Index::build(std::slice::from_ref(&path)).root_total(0))
        } else {
            (Kind::File, meta.len())
        };
        // With a missing uninstaller the program itself may still be in use, so nothing is certain.
        out.push(Leftover { kind, path: path.display().to_string(), size, sure: sure && !p.broken });
    }

    let keys = |id: &str| open(id).map(|k| k.enum_keys().flatten().collect()).unwrap_or_default();
    let mut found: Vec<String> = SOFTWARE.iter().flat_map(|r| names.matches(r, &keys)).map(|(k, _)| k).collect();
    if p.broken && exists(&p.id) {
        found.push(p.id.clone());
    }
    out.extend(found.into_iter().map(|path| Leftover { kind: Kind::Registry, path, size: 0, sure: false }));
    Ok(out)
}

fn entries(dir: &str) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

/// Only shortcuts: a folder on the desktop with a program's name is the user's own.
fn shortcuts(dir: &str) -> Vec<String> {
    let mut all = entries(dir);
    all.retain(|n| n.ends_with(".lnk"));
    all
}

/// Folders where programs put their files and shortcuts.
fn file_roots() -> Vec<String> {
    let menu = r"Microsoft\Windows\Start Menu\Programs";
    [
        ("ProgramFiles", ""),
        ("ProgramFiles(x86)", ""),
        ("ProgramData", ""),
        ("ProgramData", menu),
        ("APPDATA", ""),
        ("APPDATA", menu),
        ("LOCALAPPDATA", ""),
        ("LOCALAPPDATA", "Programs"),
        ("USERPROFILE", r"AppData\LocalLow"),
    ]
    .iter()
    .filter_map(|(var, sub)| below(var, sub))
    .collect()
}

fn desktops() -> Vec<String> {
    ["USERPROFILE", "PUBLIC"].iter().filter_map(|var| below(var, "Desktop")).collect()
}

fn below(var: &str, sub: &str) -> Option<String> {
    let p = PathBuf::from(std::env::var_os(var)?).join(sub);
    Some(p.display().to_string().trim_end_matches('\\').to_string())
}

/// Remove one leftover: files go to the Recycle Bin, keys are exported first.
pub fn remove(item: &Leftover) -> Result<(), String> {
    if item.kind != Kind::Registry {
        return crate::trash::delete(Path::new(&item.path));
    }
    if !key_is_removable(&item.path) {
        return Err("protected registry key".into());
    }
    let (root, sub) = hive(&item.path).ok_or("unknown registry hive")?;
    backup(&item.path)?;
    root.delete_subkey_all(sub).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => "access denied (try Sift as administrator)".to_string(),
        _ => e.to_string(),
    })
}

/// Only `Software\X`, `Software\X\Y` or an uninstall entry, never a shared key.
fn key_is_removable(key: &str) -> bool {
    SOFTWARE.iter().any(|base| {
        let Some(rest) = key.strip_prefix(base).and_then(|r| r.strip_prefix('\\')) else { return false };
        if let Some(entry) = rest.strip_prefix(UNINSTALL).and_then(|r| r.strip_prefix('\\')) {
            return !entry.is_empty() && !entry.contains('\\');
        }
        let parts: Vec<&str> = rest.split('\\').collect();
        parts.len() <= 2 && !SHARED.contains(&squash(parts[0]).as_str()) && parts.iter().all(|p| !p.is_empty())
    })
}

/// Where the `.reg` files go. Double-click one to restore the key.
fn backup_dir() -> Result<PathBuf, String> {
    let base = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA is not set")?;
    Ok(PathBuf::from(base).join(r"Sift\registry-backups"))
}

fn backup(key: &str) -> Result<(), String> {
    let dir = backup_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("no registry backup: {e}"))?;
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let name: String = key.chars().map(|c| if c.is_alphanumeric() { c } else { '_' }).take(120).collect();
    let file = dir.join(format!("{now}-{name}.reg"));
    let reg = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or(r"C:\Windows".into())).join(r"System32\reg.exe");
    let out = crate::hidden(&reg)
        .args(["export", key])
        .arg(&file)
        .args(["/y", "/reg:64"])
        .output()
        .map_err(|e| format!("no registry backup: {e}"))?;
    if !out.status.success() || !file.metadata().is_ok_and(|m| m.len() > 0) {
        return Err("no registry backup, so the key was kept".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prog(name: &str, publisher: &str) -> Program {
        Program { name: name.into(), publisher: publisher.into(), ..Default::default() }
    }

    fn cut(s: &str) -> (String, String) {
        split_command(s)
    }

    #[test]
    fn splits_uninstall_commands() {
        let own = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(cut(r#""C:\A b\u.exe" /S _?=C:\x"#), own(r"C:\A b\u.exe", r"/S _?=C:\x"));
        assert_eq!(cut(r"C:\Program Files\Foo\unins000.exe /SILENT"), own(r"C:\Program Files\Foo\unins000.exe", "/SILENT"));
        assert_eq!(cut("MsiExec.exe /I{A-B}"), own("MsiExec.exe", "/I{A-B}"));
        assert_eq!(cut("msiexec /x {A}"), own("msiexec", "/x {A}"));
        assert_eq!(cut(""), own("", ""));
    }

    #[test]
    fn msi_is_removed_not_repaired() {
        let mut p = prog("x", "");
        p.uninstall = "MsiExec.exe /I{A-B}".into();
        assert_eq!(command(&p, true).unwrap().1, "/X{A-B} /quiet /norestart");
        p.uninstall = r#""C:\u.exe""#.into();
        assert!(command(&p, true).is_err());
    }

    /// Names in the tests' fake folder that a program matches.
    fn hits(p: &Program, others: &[Program]) -> Vec<(String, bool)> {
        let tree = |d: &str| -> Vec<String> {
            let v: &[&str] = match d {
                "R" => &["Mozilla", "Firefox", "Python", "Python 3.12", "Fallout 3", "Fallout 4", "Microsoft", "Discord", "Discord Bots", "Acme"],
                r"R\Mozilla" => &["Firefox", "Thunderbird"],
                r"R\Acme" => &["Paint", "Notes"],
                _ => &[],
            };
            v.iter().map(|s| s.to_string()).collect()
        };
        Names::of(p).without(&others.iter().map(Names::of).collect::<Vec<_>>()).matches("R", &tree)
    }

    #[test]
    fn leftover_names() {
        let own = |v: &[(&str, bool)]| v.iter().map(|(s, b)| (s.to_string(), *b)).collect::<Vec<_>>();
        // The product inside the publisher's folder, never the publisher's folder itself.
        let ff = prog("Mozilla Firefox (x64 en-US)", "Mozilla");
        assert_eq!(hits(&ff, &[]), own(&[(r"R\Mozilla\Firefox", true), (r"R\Firefox", false)]));
        assert_eq!(hits(&prog("Fallout 4", "Bethesda"), &[]), own(&[(r"R\Fallout 4", true)]));
        assert_eq!(hits(&prog("Discord version 1.2.3", "Discord Inc."), &[]), own(&[(r"R\Discord", true)]));
        // Another Python is still installed, so the shared folder stays.
        let (py, py2) = (prog("Python 3.11.4 (64-bit)", "Python Software Foundation"), prog("Python 3.12.1 (64-bit)", "Python Software Foundation"));
        assert_eq!(hits(&py, &[py2]), own(&[]));
        // A program named like its publisher must not take the other products with it.
        assert_eq!(hits(&prog("Acme", "Acme Inc."), &[prog("Acme Paint", "Acme Inc.")]), own(&[]));
        assert_eq!(hits(&prog("Microsoft Windows", "Microsoft Corporation"), &[]), own(&[]));
    }

    #[test]
    fn own_folders_on_the_desktop_are_kept() {
        let dir = std::env::temp_dir().join(format!("sift-desk-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("Celeste")).unwrap();
        std::fs::write(dir.join("Celeste.lnk"), b"").unwrap();
        let root = dir.display().to_string();
        let found = Names::of(&prog("Celeste", "")).matches(&root, &shortcuts);
        assert_eq!(found, [(format!(r"{root}\Celeste.lnk"), true)]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn shared_registry_keys_are_kept() {
        for k in [r"HKCU\Software\Foo", r"HKLM\SOFTWARE\WOW6432Node\Foo\Bar", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Foo"] {
            assert!(key_is_removable(k), "{k}");
        }
        for k in [
            r"HKCU\Software", r"HKCU\Software\", r"HKLM\SOFTWARE\Microsoft", r"HKLM\SOFTWARE\WOW6432Node", r"HKLM\SYSTEM\Foo",
            r"HKLM\SOFTWARE\Classes\.txt", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall",
        ] {
            assert!(!key_is_removable(k), "{k}");
        }
    }
}
