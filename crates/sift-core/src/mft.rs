//! NTFS fast path: enumerate every file on a volume with FSCTL_ENUM_USN_DATA.
//! Needs admin rights; callers fall back to a walk when `scan` fails.

use std::path::Path;
use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;
use windows_sys::Win32::System::Ioctl::{FSCTL_ENUM_USN_DATA, MFT_ENUM_DATA_V0};

pub struct Entry {
    pub frn: u64,
    pub parent: u64,
    pub name: String,
    pub is_dir: bool,
}

/// File reference numbers carry a 16-bit sequence number in the top bits.
const FRN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

/// True for paths like `C:\`.
pub fn is_volume_root(p: &Path) -> bool {
    let s = p.as_os_str().to_string_lossy();
    s.len() == 3 && s.as_bytes()[1] == b':' && s.as_bytes()[2] == b'\\'
}

pub fn scan(root: &Path) -> std::io::Result<Vec<Entry>> {
    let letter = &root.as_os_str().to_string_lossy()[..2];
    let dev: Vec<u16> = format!("\\\\.\\{letter}").encode_utf16().chain([0]).collect();
    // SAFETY: plain Win32 calls; the handle is closed below on every path.
    let h = unsafe {
        CreateFileW(
            dev.as_ptr(),
            GENERIC_READ,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            std::ptr::null(),
            OPEN_EXISTING,
            0,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(std::io::Error::last_os_error());
    }
    let result = enumerate(h);
    unsafe { CloseHandle(h) };
    result
}

fn enumerate(h: windows_sys::Win32::Foundation::HANDLE) -> std::io::Result<Vec<Entry>> {
    let mut med = MFT_ENUM_DATA_V0 { StartFileReferenceNumber: 0, LowUsn: 0, HighUsn: i64::MAX };
    let mut buf = vec![0u64; 1 << 17]; // 1 MiB, u64 for alignment
    let mut out = Vec::new();
    loop {
        let mut got = 0u32;
        let ok = unsafe {
            DeviceIoControl(
                h,
                FSCTL_ENUM_USN_DATA,
                &med as *const _ as *const _,
                size_of::<MFT_ENUM_DATA_V0>() as u32,
                buf.as_mut_ptr() as *mut _,
                (buf.len() * 8) as u32,
                &mut got,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            let err = std::io::Error::last_os_error();
            // ERROR_HANDLE_EOF: done.
            if err.raw_os_error() == Some(38) {
                return Ok(out);
            }
            return Err(err);
        }
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr() as *const u8, got as usize) };
        med.StartFileReferenceNumber = u64::from_le_bytes(bytes[..8].try_into().unwrap());
        let mut off = 8;
        // USN_RECORD_V2 layout, see winioctl.h.
        while off + 60 <= bytes.len() {
            let r = &bytes[off..];
            let len = u32::from_le_bytes(r[..4].try_into().unwrap()) as usize;
            if len == 0 || off + len > bytes.len() {
                break;
            }
            let major = u16::from_le_bytes(r[4..6].try_into().unwrap());
            if major == 2 {
                let frn = u64::from_le_bytes(r[8..16].try_into().unwrap()) & FRN_MASK;
                let parent = u64::from_le_bytes(r[16..24].try_into().unwrap()) & FRN_MASK;
                let attrs = u32::from_le_bytes(r[52..56].try_into().unwrap());
                let nlen = u16::from_le_bytes(r[56..58].try_into().unwrap()) as usize;
                let noff = u16::from_le_bytes(r[58..60].try_into().unwrap()) as usize;
                let name: Vec<u16> = r[noff..noff + nlen]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&c| u16::from_le_bytes(c))
                    .collect();
                out.push(Entry {
                    frn,
                    parent,
                    name: String::from_utf16_lossy(&name),
                    is_dir: attrs & FILE_ATTRIBUTE_DIRECTORY != 0,
                });
            }
            off += len;
        }
    }
}
