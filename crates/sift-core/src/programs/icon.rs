//! Program icons, read from .ico and .exe files.

use super::Program;
use super::win::{expand, open, split_command};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::Shell::SHDefExtractIconW;
use windows_sys::Win32::UI::WindowsAndMessaging::{DI_MASK, DI_NORMAL, DestroyIcon, DrawIconEx, HICON};

/// The program's icon as `size` × `size` pixels, RGBA with premultiplied alpha.
pub fn icon(p: &Program, size: u32) -> Option<Vec<u8>> {
    // Last resort: the uninstaller's own icon, which is often the program's.
    let exe = split_command(&expand(&p.uninstall)).0;
    let exe = if exe.to_lowercase().contains("msiexec") { String::new() } else { exe };
    let sources = [p.icon.clone(), msi_icon(&p.id).unwrap_or_default(), exe];
    sources.iter().filter(|s| !s.is_empty()).find_map(|s| {
        let (file, index) = split(&expand(s));
        let wide: Vec<u16> = file.encode_utf16().chain([0]).collect();
        let mut handle: HICON = std::ptr::null_mut();
        // The low half of the last argument is the size of the large icon.
        let ok = unsafe { SHDefExtractIconW(wide.as_ptr(), index, 0, &mut handle, std::ptr::null_mut(), size) };
        if ok != 0 || handle.is_null() {
            return None;
        }
        let pixels = pixels(handle, size as i32);
        unsafe { DestroyIcon(handle) };
        pixels
    })
}

/// `"C:\x.exe",-3` → path and icon number.
fn split(s: &str) -> (String, i32) {
    let s = s.trim();
    let (file, index) = match s.rsplit_once(',').map(|(f, i)| (f, i.trim().parse())) {
        Some((f, Ok(i))) => (f, i),
        _ => (s, 0),
    };
    (file.trim().trim_matches('"').to_string(), index)
}

/// MSI packages keep their icon under a product key with a shuffled GUID.
fn msi_icon(id: &str) -> Option<String> {
    let code = packed_guid(id.rsplit('\\').next()?)?;
    let user = id.starts_with("HKCU");
    let base = if user { r"HKCU\Software\Microsoft\Installer\Products" } else { r"HKLM\SOFTWARE\Classes\Installer\Products" };
    open(&format!(r"{base}\{code}"))?.get_value("ProductIcon").ok()
}

/// `{12345678-ABCD-EF01-2345-6789ABCDEF01}` → the first three groups reversed, then digit pairs swapped.
fn packed_guid(guid: &str) -> Option<String> {
    let groups: Vec<&str> = guid.strip_prefix('{')?.strip_suffix('}')?.split('-').collect();
    if groups.iter().map(|g| g.len()).ne([8, 4, 4, 4, 12]) || !guid.is_ascii() {
        return None;
    }
    let head = groups[..3].iter().flat_map(|g| g.chars().rev());
    let tail: Vec<char> = groups[3..].concat().chars().collect();
    Some(head.chain(tail.chunks(2).flat_map(|p| [p[1], p[0]])).collect())
}

fn pixels(icon: HICON, size: i32) -> Option<Vec<u8>> {
    let mut out = draw(icon, size, DI_NORMAL)?;
    if out.chunks(4).all(|p| p[3] == 0) {
        // Old icons have no alpha, only a mask that is black where the icon is.
        let mask = draw(icon, size, DI_MASK)?;
        for (p, m) in out.chunks_mut(4).zip(mask.chunks(4)) {
            if m[0] == 0 { p[3] = 255 } else { p.fill(0) }
        }
    }
    Some(out)
}

fn draw(icon: HICON, size: i32, flags: u32) -> Option<Vec<u8>> {
    let mut info: BITMAPINFO = unsafe { std::mem::zeroed() };
    info.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = size;
    info.bmiHeader.biHeight = -size; // top row first
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    let mut bits = std::ptr::null_mut();
    // SAFETY: `bits` points to size * size * 4 bytes owned by `bmp`, which lives until after the copy.
    unsafe {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let bmp = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bmp.is_null() {
            DeleteDC(dc);
            return None;
        }
        let old = SelectObject(dc, bmp as _);
        let ok = DrawIconEx(dc, 0, 0, icon, size, size, 0, std::ptr::null_mut(), flags as _);
        GdiFlush();
        let mut out = std::slice::from_raw_parts(bits as *const u8, (size * size * 4) as usize).to_vec();
        SelectObject(dc, old);
        DeleteObject(bmp as _);
        DeleteDC(dc);
        out.chunks_mut(4).for_each(|p| p.swap(0, 2));
        (ok != 0).then_some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icon_sources() {
        assert_eq!(split(r#""C:\a, b\x.exe",-3"#), (r"C:\a, b\x.exe".to_string(), -3));
        assert_eq!(split(r"C:\x.ico"), (r"C:\x.ico".to_string(), 0));
        assert_eq!(packed_guid("{12345678-ABCD-EF01-2345-6789ABCDEF01}").unwrap(), "87654321DCBA10FE32547698BADCFE10");
        assert_eq!(packed_guid("{x}"), None);
    }

    #[test]
    fn reads_an_icon_from_an_exe() {
        let p = Program { icon: r"%SystemRoot%\explorer.exe,0".into(), ..Default::default() };
        let px = icon(&p, 32).unwrap();
        assert_eq!(px.len(), 32 * 32 * 4);
        assert!(px.chunks(4).any(|p| p[3] == 255));
    }
}
