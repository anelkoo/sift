//! Installed programs: list them, run their uninstallers, find what they leave behind.

use std::path::PathBuf;

#[cfg(windows)]
mod icon;
#[cfg(windows)]
mod win;
#[cfg(windows)]
pub use icon::icon;
#[cfg(windows)]
pub use win::{leftovers, list, remove, uninstall};

#[derive(Debug, Clone, Default)]
pub struct Program {
    /// Registry path of the uninstall entry. Empty for a program that is already gone.
    pub id: String,
    pub name: String,
    pub version: String,
    pub publisher: String,
    pub location: Option<PathBuf>,
    /// Size in bytes as the installer reported it, 0 when unknown.
    pub size: u64,
    /// `2026-12-22`, empty when unknown.
    pub installed: String,
    /// The program's own uninstall command.
    pub uninstall: String,
    /// The same without any windows, if the program offers one.
    pub quiet: Option<String>,
    /// File with the program's icon, as `path` or `path,number`.
    pub icon: String,
    /// The uninstall command points to a file that no longer exists.
    pub broken: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    Registry,
}

/// Something a program left behind.
#[derive(Debug, Clone)]
pub struct Leftover {
    pub kind: Kind,
    /// File system path, or a registry key like `HKCU\Software\Foo`.
    pub path: String,
    pub size: u64,
    /// Safe to select by default. Registry keys never are.
    pub sure: bool,
}

/// Programs that `query` names: an exact id, else an exact name, else a part of the name.
pub fn find<'a>(all: &'a [Program], query: &str) -> Vec<&'a Program> {
    let q = query.to_lowercase();
    let pick = |f: &dyn Fn(&Program) -> bool| all.iter().filter(|p| f(p)).collect::<Vec<_>>();
    let tests: [&dyn Fn(&Program) -> bool; 3] = [
        &|p| p.id.to_lowercase() == q,
        &|p| p.name.to_lowercase() == q,
        &|p| p.name.to_lowercase().contains(&q),
    ];
    tests.iter().map(|t| pick(t)).find(|v| !v.is_empty()).unwrap_or_default()
}

#[cfg(not(windows))]
mod other {
    use super::*;
    const TODO: &str = "the uninstaller only works on Windows so far";

    pub fn list() -> Result<Vec<Program>, String> {
        Err(TODO.into())
    }
    pub fn uninstall(_: &Program, _: bool, _: impl FnMut(bool) -> bool) -> Result<bool, String> {
        Err(TODO.into())
    }
    pub fn leftovers(_: &Program) -> Result<Vec<Leftover>, String> {
        Err(TODO.into())
    }
    pub fn icon(_: &Program, _: u32) -> Option<Vec<u8>> {
        None
    }
    pub fn remove(_: &Leftover) -> Result<(), String> {
        Err(TODO.into())
    }
}
#[cfg(not(windows))]
pub use other::{icon, leftovers, list, remove, uninstall};
