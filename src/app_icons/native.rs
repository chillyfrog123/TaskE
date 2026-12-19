//! Extract resources from local binaries without opening them as programs.
use std::{
    borrow::Cow,
    os::windows::ffi::OsStrExt,
    path::{Component, Path, PathBuf, Prefix},
    ptr::null_mut,
};
use windows_sys::Win32::{
    Graphics::Gdi::*,
    Storage::FileSystem::*,
    System::Environment::ExpandEnvironmentStringsW,
    UI::{Shell::ExtractIconExW, WindowsAndMessaging::*},
};

const SIZE: i32 = 32;

fn expand(text: &str) -> Option<Cow<'_, str>> {
    if text.contains('\0') {
        return None;
    }
    if !text.contains('%') {
        return Some(Cow::Borrowed(text));
    }
    let raw = text.encode_utf16().chain([0]).collect::<Vec<_>>();
    let size = unsafe { ExpandEnvironmentStringsW(raw.as_ptr(), null_mut(), 0) };
    if !(1..=32768).contains(&size) {
        return None;
    }
    let mut buffer = vec![0; size as usize];
    let len = unsafe { ExpandEnvironmentStringsW(raw.as_ptr(), buffer.as_mut_ptr(), size) };
    if len == 0 || len > size {
        return None;
    }
    Some(Cow::Owned(
        String::from_utf16(&buffer[..len as usize - 1]).ok()?,
    ))
}

/// Parse the executable portion only. Never search PATH or invoke a shell.
pub fn startup_path(command: &str) -> Option<PathBuf> {
    let expanded = expand(command.trim())?;
    let command = expanded.trim_start();
    let first = command.split_ascii_whitespace().next()?;
    let file = if let Some(quoted) = command.strip_prefix('"') {
        quoted.split_once('"')?.0
    } else if [
        "cmd",
        "explorer",
        "powershell",
        "rundll32",
        "wscript",
        "msiexec",
    ]
    .iter()
    .any(|name| first.eq_ignore_ascii_case(name))
    {
        return system_executable(&format!("{first}.exe"));
    } else {
        // Registry entries and raw startup-folder paths can contain spaces
        // without surrounding quotes. Stop at the first file suffix boundary.
        let bytes = command.as_bytes();
        let pos = bytes
            .windows(4)
            .enumerate()
            .find(|&(i, suffix)| {
                [b".exe", b".lnk", b".com", b".ico"]
                    .iter()
                    .any(|s| suffix.eq_ignore_ascii_case(*s))
                    && bytes
                        .get(i + 4)
                        .is_none_or(|b| b.is_ascii_whitespace() || *b == b',')
            })?
            .0;
        &command[..pos + 4]
    };
    let path = Path::new(file);
    if local_drive(path).is_some() {
        return Some(path.to_owned());
    }
    // A bare system executable may appear in Run entries. Do not look in
    // the current working directory, which could be a network share.
    if path.file_name()? != path.as_os_str() || file.contains(':') {
        return None;
    }
    system_executable(file)
}

fn system_executable(file: &str) -> Option<PathBuf> {
    let root = PathBuf::from(std::env::var_os("SystemRoot")?);
    let path = if file.eq_ignore_ascii_case("explorer.exe") {
        root.join(file)
    } else if file.eq_ignore_ascii_case("powershell.exe") {
        root.join(r"System32\WindowsPowerShell\v1.0").join(file)
    } else {
        root.join("System32").join(file)
    };
    local_drive(&path).map(|_| path)
}

fn local_drive(path: &Path) -> Option<u8> {
    let mut parts = path.components();
    let Component::Prefix(prefix) = parts.next()? else {
        return None;
    };
    let Prefix::Disk(letter) = prefix.kind() else {
        return None;
    };
    if !matches!(parts.next()?, Component::RootDir) {
        return None;
    }
    for component in parts {
        let Component::Normal(name) = component else {
            return None;
        };
        if name
            .as_encoded_bytes()
            .iter()
            .any(|c| matches!(c, 0..=31 | b':' | b'*' | b'?' | b'<' | b'>' | b'|' | b'"'))
        {
            return None;
        }
    }
    Some(letter)
}

pub(super) fn checked_file(path: &Path) -> Option<Vec<u16>> {
    let drive = local_drive(path)?;
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    const DRIVE_FIXED: u32 = 3;
    if unsafe { GetDriveTypeW(root.as_ptr()) } != DRIVE_FIXED {
        return None;
    }
    // Check components from the root, before traversing a junction, symlink
    // or cloud placeholder. Reject mapped drives and UNC/device paths above.
    let mut wide = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    let mut attrs = 0;
    for i in 3..wide.len() {
        if !matches!(wide[i], 0 | 47 | 92) {
            continue;
        }
        let saved = std::mem::replace(&mut wide[i], 0);
        attrs = unsafe { GetFileAttributesW(wide.as_ptr()) };
        wide[i] = saved;
        if attrs == INVALID_FILE_ATTRIBUTES
            || attrs
                & (FILE_ATTRIBUTE_REPARSE_POINT
                    | FILE_ATTRIBUTE_OFFLINE
                    | FILE_ATTRIBUTE_RECALL_ON_OPEN
                    | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS)
                != 0
        {
            return None;
        }
    }
    (attrs & FILE_ATTRIBUTE_DIRECTORY == 0).then_some(wide)
}

pub(super) fn load(path: &Path) -> Option<image::RgbaImage> {
    // Squirrel-based apps register the shared updater for sign-in. Their
    // app-specific icon usually sits alongside it.
    if path.file_name()?.eq_ignore_ascii_case("Update.exe")
        && let Some(icon) = extract(&path.with_file_name("app.ico"), 0)
    {
        return Some(icon);
    }
    if path.extension()?.eq_ignore_ascii_case("lnk") {
        checked_file(path)?;
        let link = super::shortcut::read(path)?;
        for (file, index) in link {
            if let Some(raw) = expand(&file)
                && let Some(pixels) = extract(Path::new(raw.trim_matches('"')), index)
            {
                return Some(pixels);
            }
        }
        None
    } else {
        extract(path, 0)
    }
}

fn extract(path: &Path, index: i32) -> Option<image::RgbaImage> {
    let ext = path.extension()?;
    if !["exe", "dll", "com", "ico"]
        .iter()
        .any(|s| ext.eq_ignore_ascii_case(s))
    {
        return None;
    }
    let path = checked_file(path)?;
    let mut icon = null_mut();
    unsafe { ExtractIconExW(path.as_ptr(), index, &mut icon, null_mut(), 1) };
    if icon.is_null() {
        return None;
    }
    let pixels = draw(icon);
    unsafe { DestroyIcon(icon) };
    pixels
}

// Render onto black and white in the same top-down DIB. The difference
// recovers alpha for both classic masked and modern translucent icons.
fn draw(icon: HICON) -> Option<image::RgbaImage> {
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: SIZE,
            biHeight: -2 * SIZE,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let dc = unsafe { CreateCompatibleDC(null_mut()) };
    if dc.is_null() {
        return None;
    }
    let mut bits = null_mut();
    let bmp = unsafe { CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0) };
    let mut out = None;
    if !bmp.is_null() {
        let previous = unsafe { SelectObject(dc, bmp) };
        if !previous.is_null() && !bits.is_null() {
            const BYTES: usize = (SIZE * SIZE * 4) as usize;
            let bits = bits.cast::<u8>();
            // SAFETY: the two square 32-bit images are contiguous in this
            // DIB. Read only after GDI has flushed its pending draw calls.
            unsafe {
                bits.write_bytes(0, BYTES);
                bits.add(BYTES).write_bytes(255, BYTES);
                let black = DrawIconEx(dc, 0, 0, icon, SIZE, SIZE, 0, null_mut(), DI_NORMAL);
                let white = DrawIconEx(dc, 0, SIZE, icon, SIZE, SIZE, 0, null_mut(), DI_NORMAL);
                if GdiFlush() != 0 && black != 0 && white != 0 {
                    out = pixels(std::slice::from_raw_parts(bits, BYTES * 2));
                }
                SelectObject(dc, previous);
            }
        }
        unsafe { DeleteObject(bmp) };
    }
    unsafe { DeleteDC(dc) };
    out
}

fn pixels(data: &[u8]) -> Option<image::RgbaImage> {
    let (black, white) = data.split_at(data.len() / 2);
    let mut bgra = black.to_vec();
    let mut visible = false;
    for (p, w) in bgra.chunks_exact_mut(4).zip(white.chunks_exact(4)) {
        let alpha = 255 - w[1].saturating_sub(p[1]);
        p[3] = alpha;
        visible |= alpha != 0;
        // GPUI RenderImage expects straight BGRA, not GDI's premultiplied BGR.
        if (1..255).contains(&alpha) {
            for c in &mut p[..3] {
                *c = ((u16::from(*c) * 255) / u16::from(alpha)).min(255) as u8;
            }
        }
    }
    if !visible {
        return None;
    }
    image::RgbaImage::from_raw(SIZE as u32, SIZE as u32, bgra)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn path_parsing_is_independent_of_command_arguments() {
        assert_eq!(
            startup_path(r#""C:\App Files\App.exe" "D:\Other.exe""#),
            Some(PathBuf::from(r"C:\App Files\App.exe"))
        );
        assert_eq!(
            startup_path(r"C:\App Files\App.EXE -s"),
            Some(PathBuf::from(r"C:\App Files\App.EXE"))
        );
        assert_eq!(
            startup_path(r"C:\Startup\Some App.lnk"),
            Some(PathBuf::from(r"C:\Startup\Some App.lnk"))
        );
        assert_eq!(
            startup_path(r"%SystemRoot%\explorer.exe"),
            Some(PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("explorer.exe"))
        );
        assert_eq!(
            startup_path(r#"cmd /c "C:\Tools\Helper.exe""#),
            startup_path(r"%SystemRoot%\System32\cmd.exe")
        );
        assert_eq!(
            startup_path(r#"PowerShell.exe -File "C:\Tools\startup.ps1""#),
            startup_path(r"%SystemRoot%\System32\WindowsPowerShell\v1.0\PowerShell.exe")
        );
        assert_eq!(
            startup_path(r"C:\Program Files\WindowsApps\Vendor.Product_1\Łódź.exe"),
            Some(PathBuf::from(
                r"C:\Program Files\WindowsApps\Vendor.Product_1\Łódź.exe"
            ))
        );
    }
    #[test]
    fn reject_remote_or_ambiguous_paths_before_file_access() {
        for command in [
            r"\\example\share\run.exe",
            r"\\?\UNC\server\folder\run.lnk",
            r"C:\a\..\drive.exe",
            r"C:\path\file:stream.exe",
            r#"C:\App"bad.exe"#,
            r"C:\path\*.exe",
            r"..\run.exe",
            r"C:run.exe",
            "a\0b.exe",
            "package!app",
        ] {
            assert!(startup_path(command).is_none(), "{command:?}");
        }
    }

    #[test]
    fn icon_compositing_preserves_bgra_and_recovers_transparency() {
        let half = (SIZE * SIZE * 4) as usize;
        let mut data = vec![0u8; half * 2];
        data[half..].fill(255);
        assert!(pixels(&data).is_none());
        data[..4].copy_from_slice(&[0, 0, 128, 0]);
        data[half..half + 4].copy_from_slice(&[127, 127, 255, 0]);
        let icon = pixels(&data).unwrap();
        assert_eq!(icon.get_pixel(0, 0).0, [0, 0, 255, 128]);
        assert_eq!(icon.get_pixel(1, 0).0, [0, 0, 0, 0]);
    }
    #[test]
    #[ignore = "Read the icon from the local Windows shell executable"]
    fn real_windows_icon() {
        let app = startup_path(r"%SystemRoot%\explorer.exe").unwrap();
        let pixels = load(&app).unwrap();
        assert_eq!(pixels.dimensions(), (32, 32));
        assert!(pixels.pixels().any(|p| p[3] > 0));
        assert!(pixels.pixels().any(|p| p[3] == 0));
    }
}
