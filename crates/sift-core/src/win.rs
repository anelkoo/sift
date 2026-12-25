//! Starting programs through the Windows shell, which can ask for admin rights.

use std::path::Path;
use std::time::Duration;
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
use windows_sys::Win32::UI::Shell::*;

pub(crate) struct Process(HANDLE);

impl Process {
    /// Wait up to `time`; true once the process has ended.
    pub fn wait(&self, time: Duration) -> bool {
        self.0.is_null() || unsafe { WaitForSingleObject(self.0, time.as_millis() as u32) } != WAIT_TIMEOUT
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// Lets the installer see that Sift is open (`AppMutex` in `installer/sift.iss`).
/// The handle is never closed: Windows drops it when the process ends.
pub fn mark_running() {
    unsafe { CreateMutexW(std::ptr::null(), 0, wide("SiftIsRunning").as_ptr()) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Start `file`. Unlike `Command`, this shows the admin prompt when the program needs it.
pub(crate) fn shell_execute(file: &str, args: &str, verb: Option<&str>) -> Result<Process, String> {
    let (file, args, verb) = (wide(file), wide(args), verb.map(wide));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
    info.lpFile = file.as_ptr();
    info.lpParameters = args.as_ptr();
    info.lpVerb = verb.as_ref().map_or(std::ptr::null(), |v| v.as_ptr());
    info.nShow = 1;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(Process(info.hProcess))
}

/// Show the Windows properties window of a file or folder.
/// It belongs to the calling thread, which has to keep handling window messages.
pub fn properties(p: &Path) -> Result<(), String> {
    let (file, verb) = (wide(&p.to_string_lossy()), wide("properties"));
    let mut info: SHELLEXECUTEINFOW = unsafe { std::mem::zeroed() };
    info.cbSize = size_of::<SHELLEXECUTEINFOW>() as u32;
    info.fMask = SEE_MASK_INVOKEIDLIST;
    info.lpFile = file.as_ptr();
    info.lpVerb = verb.as_ptr();
    info.nShow = 1;
    if unsafe { ShellExecuteExW(&mut info) } == 0 {
        return Err(std::io::Error::last_os_error().to_string());
    }
    Ok(())
}

/// A command that does not flash a console window.
pub(crate) fn hidden(exe: &Path) -> std::process::Command {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let mut c = std::process::Command::new(exe);
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

pub fn is_admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

/// Start this program again with admin rights. Fails when the user says no.
pub fn relaunch_as_admin() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // A backslash before the closing quote has to be doubled: "C:\\".
    let quote = |a: String| format!("\"{a}{}\"", if a.ends_with('\\') { "\\" } else { "" });
    let args: Vec<String> = std::env::args().skip(1).map(quote).collect();
    shell_execute(&exe.to_string_lossy(), &args.join(" "), Some("runas")).map(|_| ())
}
