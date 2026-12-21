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
    /// Bytes of the unnamed data stream; 0 when unknown.
    pub size: u64,
    /// Seconds since 1970; 0 when unknown.
    pub modified: u32,
}

/// File reference numbers carry a 16-bit sequence number in the top bits.
const FRN_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

/// True for paths like `C:\`.
pub fn is_volume_root(p: &Path) -> bool {
    let s = p.as_os_str().to_string_lossy();
    s.len() == 3 && s.as_bytes()[1] == b':' && s.as_bytes()[2] == b'\\'
}

/// Entries plus a one-line note on how the `$MFT` read for sizes went.
pub fn scan(root: &Path) -> std::io::Result<(Vec<Entry>, String)> {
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
    let mut entries = result?;
    // Names and parents are enough for search; sizes and times are a bonus.
    // If `$MFT` cannot be read, they stay 0.
    let mut meta = Vec::new();
    let note = match read_meta(&letter[..1], &mut meta) {
        Ok(()) => format!("$MFT: {} records, {} with size", meta.len(), meta.iter().filter(|m| m.0 > 0).count()),
        Err(e) => format!("$MFT: no sizes, read stopped after {} records: {e}", meta.len()),
    };
    for e in &mut entries {
        if let Some(m) = meta.get(e.frn as usize) {
            // Directories keep size 0 but get their time.
            if !e.is_dir {
                e.size = m.0;
            }
            e.modified = m.1;
        }
    }
    Ok((entries, note))
}

/// Read the `$MFT` straight from the raw volume and push `(size, modified)`
/// per record number into `out`. The `$MFT` file itself cannot be opened (access
/// denied, even as admin), so the boot sector gives the location of record 0,
/// whose `$DATA` run list gives the rest. On an error `out` keeps what was read.
fn read_meta(letter: &str, out: &mut Vec<(u64, u32)>) -> std::io::Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    use std::os::windows::fs::OpenOptionsExt;
    let bad = |m: &str| std::io::Error::other(m.to_string());
    let mut f = std::fs::OpenOptions::new().read(true).share_mode(7).open(format!("\\\\.\\{letter}:"))?;
    // Read 4096 bytes: the boot sector is one sector, and this is aligned for 512 and 4096 byte sectors.
    let mut boot = vec![0u8; 4096];
    f.read_exact(&mut boot)?;
    if &boot[3..7] != b"NTFS" {
        return Err(bad("not an NTFS boot sector"));
    }
    let bpc = u16::from_le_bytes(boot[0x0B..0x0D].try_into().unwrap()) as usize * boot[0x0D] as usize;
    let mft_lcn = u64::from_le_bytes(boot[0x30..0x38].try_into().unwrap());
    let cpr = boot[0x40] as i8;
    let rec = if cpr > 0 { cpr as usize * bpc } else { 1usize << (-(cpr as i32)) };
    if bpc == 0 || bpc > 65536 || !rec.is_power_of_two() || !(256..=65536).contains(&rec) {
        return Err(bad("unexpected NTFS geometry"));
    }

    // Record 0 describes the $MFT itself.
    f.seek(SeekFrom::Start(mft_lcn * bpc as u64))?;
    let mut first = vec![0u8; rec.max(bpc)];
    f.read_exact(&mut first)?;
    let (runs, data_len) = mft_extents(&mut first[..rec]).ok_or_else(|| bad("cannot read the $MFT run list"))?;

    let mut remaining = data_len;
    let mut buf = vec![0u8; 4 << 20];
    for (lcn, clusters) in runs {
        let (mut pos, end) = (lcn * bpc as u64, (lcn + clusters) * bpc as u64);
        while pos < end && remaining > 0 {
            let n = ((end - pos) as usize).min(buf.len());
            f.seek(SeekFrom::Start(pos))?;
            f.read_exact(&mut buf[..n])?;
            for r in buf[..n].chunks_exact_mut(rec) {
                if remaining < rec as u64 {
                    return Ok(());
                }
                remaining -= rec as u64;
                out.push(parse_record(r).unwrap_or((0, 0)));
            }
            pos += n as u64;
        }
    }
    Ok(())
}

/// Undo the fixups: the last two bytes of every 512-byte sector hold a check
/// value, the real bytes sit in the update sequence array. False for a torn record.
fn fix_up(rec: &mut [u8]) -> bool {
    let (usa, cnt) = (
        u16::from_le_bytes(rec[4..6].try_into().unwrap()) as usize,
        u16::from_le_bytes(rec[6..8].try_into().unwrap()) as usize,
    );
    if usa + cnt * 2 > rec.len() {
        return false;
    }
    for i in 1..cnt {
        let end = i * 512;
        if end > rec.len() {
            break;
        }
        if rec[end - 2..end] != rec[usa..usa + 2] {
            return false;
        }
        rec[end - 2] = rec[usa + 2 * i];
        rec[end - 1] = rec[usa + 2 * i + 1];
    }
    true
}

/// Run list of the `$MFT`'s own `$DATA` from record 0: `(first cluster, cluster count)` per
/// extent, and the data length in bytes.
fn mft_extents(rec: &mut [u8]) -> Option<(Vec<(u64, u64)>, u64)> {
    if rec.len() < 0x30 || &rec[..4] != b"FILE" || !fix_up(rec) {
        return None;
    }
    let mut off = u16::from_le_bytes(rec[0x14..0x16].try_into().unwrap()) as usize;
    while off + 8 <= rec.len() {
        let ty = u32::from_le_bytes(rec[off..off + 4].try_into().unwrap());
        let alen = u32::from_le_bytes(rec[off + 4..off + 8].try_into().unwrap()) as usize;
        if ty == 0xFFFF_FFFF || alen == 0 || off + alen > rec.len() {
            return None;
        }
        if ty == 0x80 && rec[off + 8] == 1 && rec[off + 9] == 0 {
            let run_off = u16::from_le_bytes(rec[off + 0x20..off + 0x22].try_into().unwrap()) as usize;
            let len = u64::from_le_bytes(rec[off + 0x30..off + 0x38].try_into().unwrap());
            return Some((parse_runs(&rec[off + run_off..off + alen]), len));
        }
        off += alen;
    }
    None
}

/// NTFS run list: a header byte (low nibble: bytes of the length, high nibble: bytes
/// of the signed offset from the previous run), then length and offset. 0 ends it.
/// Runs without an offset are sparse and left out.
fn parse_runs(b: &[u8]) -> Vec<(u64, u64)> {
    let (mut runs, mut i, mut lcn) = (Vec::new(), 0, 0i64);
    while i < b.len() && b[i] != 0 {
        let (ln, on) = ((b[i] & 0xF) as usize, (b[i] >> 4) as usize);
        i += 1;
        if ln == 0 || ln > 8 || on > 8 || i + ln + on > b.len() {
            break;
        }
        let len = b[i..i + ln].iter().rev().fold(0u64, |a, &x| a << 8 | x as u64);
        i += ln;
        if on > 0 {
            let mut d = b[i..i + on].iter().rev().fold(0i64, |a, &x| a << 8 | x as i64);
            if b[i + on - 1] & 0x80 != 0 && on < 8 {
                d -= 1i64 << (8 * on); // sign-extend
            }
            lcn += d;
            runs.push((lcn as u64, len));
        }
        i += on;
    }
    runs
}

/// Seconds since 1970 from a Windows FILETIME (100 ns ticks since 1601).
fn filetime_secs(ft: u64) -> u32 {
    (ft / 10_000_000).saturating_sub(11_644_473_600).min(u32::MAX as u64) as u32
}

/// `(size, modified)` of one `$MFT` file record, or `None` for records that
/// are free, torn, or extension records. Files whose attributes spill into an
/// extension record (attribute list) may show size 0.
fn parse_record(rec: &mut [u8]) -> Option<(u64, u32)> {
    let u16_at = |b: &[u8], o: usize| u16::from_le_bytes(b[o..o + 2].try_into().unwrap());
    let u32_at = |b: &[u8], o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    let u64_at = |b: &[u8], o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
    let len = rec.len();
    if len < 0x30 || &rec[..4] != b"FILE" || u16_at(rec, 0x16) & 1 == 0 || u64_at(rec, 0x20) != 0 {
        return None;
    }
    if !fix_up(rec) {
        return None;
    }
    let (mut size, mut modified, mut have_size) = (0u64, 0u32, false);
    let mut off = u16_at(rec, 0x14) as usize;
    while off + 8 <= len {
        let ty = u32_at(rec, off);
        let alen = u32_at(rec, off + 4) as usize;
        if ty == 0xFFFF_FFFF || alen == 0 || off + alen > len {
            break;
        }
        let resident = rec[off + 8] == 0;
        match ty {
            0x10 if resident => {
                let v = off + u16_at(rec, off + 0x14) as usize;
                if v + 16 <= len {
                    modified = filetime_secs(u64_at(rec, v + 8));
                }
            }
            0x80 if rec[off + 9] == 0 && !have_size => {
                have_size = true;
                size = if resident && off + 0x14 <= len {
                    u32_at(rec, off + 0x10) as u64
                } else if !resident && off + 0x38 <= len {
                    u64_at(rec, off + 0x30)
                } else {
                    0
                };
            }
            _ => {}
        }
        off += alen;
    }
    Some((size, modified))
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
                    size: 0,
                    modified: 0,
                });
            }
            off += len;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 1024-byte record with a $STANDARD_INFORMATION and a resident or
    /// non-resident unnamed $DATA attribute.
    fn record(resident: bool, size: u64, ft: u64) -> Vec<u8> {
        let mut r = vec![0u8; 1024];
        r[..4].copy_from_slice(b"FILE");
        r[4..6].copy_from_slice(&0x30u16.to_le_bytes()); // fixup array offset
        r[6..8].copy_from_slice(&3u16.to_le_bytes()); // check value + 2 sectors
        r[0x14..0x16].copy_from_slice(&0x38u16.to_le_bytes());
        r[0x16..0x18].copy_from_slice(&1u16.to_le_bytes()); // in use
        // $STANDARD_INFORMATION: header 0x18, value 0x30.
        let a = 0x38;
        r[a..a + 4].copy_from_slice(&0x10u32.to_le_bytes());
        r[a + 4..a + 8].copy_from_slice(&0x48u32.to_le_bytes());
        r[a + 0x10..a + 0x14].copy_from_slice(&0x30u32.to_le_bytes());
        r[a + 0x14..a + 0x16].copy_from_slice(&0x18u16.to_le_bytes());
        r[a + 0x18 + 8..a + 0x18 + 16].copy_from_slice(&ft.to_le_bytes());
        // $DATA.
        let d = a + 0x48;
        r[d..d + 4].copy_from_slice(&0x80u32.to_le_bytes());
        r[d + 4..d + 8].copy_from_slice(&0x50u32.to_le_bytes());
        if resident {
            r[d + 0x10..d + 0x14].copy_from_slice(&(size as u32).to_le_bytes());
            r[d + 0x14..d + 0x16].copy_from_slice(&0x18u16.to_le_bytes());
        } else {
            r[d + 8] = 1;
            r[d + 0x30..d + 0x38].copy_from_slice(&size.to_le_bytes());
        }
        let end = d + 0x50;
        r[end..end + 4].copy_from_slice(&0xFFFF_FFFFu32.to_le_bytes());
        // Fixups: check value 0xAAAA, real bytes of the two sector ends = 0.
        r[0x30..0x32].copy_from_slice(&0xAAAAu16.to_le_bytes());
        r[510..512].copy_from_slice(&0xAAAAu16.to_le_bytes());
        r[1022..1024].copy_from_slice(&0xAAAAu16.to_le_bytes());
        r
    }

    // 2024-01-01 00:00:00 UTC.
    const FT: u64 = (1_704_067_200 + 11_644_473_600) * 10_000_000;

    #[test]
    fn parses_resident_and_nonresident() {
        assert_eq!(parse_record(&mut record(true, 123, FT)), Some((123, 1_704_067_200)));
        assert_eq!(parse_record(&mut record(false, 5_000_000_000, FT)), Some((5_000_000_000, 1_704_067_200)));
    }

    #[test]
    fn run_list() {
        // 0x18 clusters at 0x1234, then 5 clusters 2 before that, then a sparse run (ignored).
        let b = [0x21, 0x18, 0x34, 0x12, 0x11, 0x05, 0xFE, 0x01, 0x07, 0x00];
        assert_eq!(parse_runs(&b), [(0x1234, 0x18), (0x1232, 5)]);
    }

    #[test]
    fn rejects_free_and_torn_records() {
        let mut free = record(true, 1, FT);
        free[0x16] = 0;
        assert_eq!(parse_record(&mut free), None);
        let mut torn = record(true, 1, FT);
        torn[511] = 0x11;
        assert_eq!(parse_record(&mut torn), None);
    }
}
