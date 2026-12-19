//! Read PE version strings from local files on the background icon worker.
use std::{mem::size_of_val, path::Path, ptr::null_mut};
use windows_sys::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};

pub(crate) fn display_name(path: &Path) -> Option<String> {
    if !path.extension()?.eq_ignore_ascii_case("exe") {
        return None;
    }
    let file = super::native::checked_file(path)?;
    let size = unsafe { GetFileVersionInfoSizeW(file.as_ptr(), null_mut()) };
    if !(1..=1_048_576).contains(&size) {
        return None;
    }
    let mut block = vec![0u32; (size as usize).div_ceil(4)];
    // SAFETY: checked_file gives us a terminated local path. The aligned
    // buffer holds the full byte count requested by the version API.
    if unsafe { GetFileVersionInfoW(file.as_ptr(), 0, size, block.as_mut_ptr().cast()) } == 0 {
        return None;
    }

    // Keep the translations supplied by Windows (including localized MUI
    // strings) ahead of the common defaults for incomplete resources.
    let mut tables = Vec::new();
    for pair in query(&mut block, r"\VarFileInfo\Translation", false)
        .unwrap_or_default()
        .chunks_exact(2)
        .take(32)
    {
        tables.push((pair[0], pair[1]));
    }
    for pair in [(0x0409, 1200), (0x0409, 1252), (0, 1200), (0, 1252)] {
        if !tables.contains(&pair) {
            tables.push(pair);
        }
    }
    let mut product = None;
    for (lang, codepage) in tables {
        let mut field = |key| {
            let key = format!(r"\StringFileInfo\{lang:04x}{codepage:04x}\{key}");
            clean(query(&mut block, &key, true)?)
        };
        // FileDescription distinguishes Windows Explorer, Task Manager and
        // other components that all report the same OS as their product.
        if let Some(name) = field("FileDescription") {
            return Some(name);
        }
        if product.is_none() {
            product = field("ProductName");
        }
    }
    product
}

fn query<'a>(block: &'a mut [u32], key: &str, text: bool) -> Option<&'a [u16]> {
    let key = key.encode_utf16().chain([0]).collect::<Vec<_>>();
    let mut ptr = null_mut();
    let mut len = 0;
    let base = block.as_mut_ptr();
    if unsafe { VerQueryValueW(base.cast(), key.as_ptr(), &mut ptr, &mut len) } == 0 {
        return None;
    }
    // VerQueryValueW counts UTF-16 characters for strings, bytes for the
    // translation table. Bound both to the version block before reading.
    let offset = (ptr as usize).checked_sub(base as usize)?;
    let bytes = (len as usize).checked_mul(if text { 2 } else { 1 })?;
    if !offset.is_multiple_of(2)
        || !bytes.is_multiple_of(2)
        || offset.checked_add(bytes)? > size_of_val(block)
    {
        return None;
    }
    // SAFETY: this aligned region lies within the initialized buffer and
    // its borrow ends before another query can modify the block.
    Some(unsafe { std::slice::from_raw_parts(base.cast::<u16>().add(offset / 2), bytes / 2) })
}

fn clean(value: &[u16]) -> Option<String> {
    let words = value.split(|&v| v == 0).next()?;
    if words.len() > 512 {
        return None;
    }
    let text = String::from_utf16(words).ok()?;
    let mut name = text.trim();
    if name
        .as_bytes()
        .last_chunk::<4>()
        .is_some_and(|s| s.eq_ignore_ascii_case(b".exe"))
    {
        name = name[..name.len() - 4].trim_end();
    }
    if name.is_empty()
        || name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trims_executable_suffix_and_rejects_bad_names() {
        let decode = |s: &str| clean(&s.encode_utf16().collect::<Vec<_>>());
        assert_eq!(decode("  Łódź 工作 "), Some("Łódź 工作".into()));
        assert_eq!(decode(" Łódź 工作.ExE \0other"), Some("Łódź 工作".into()));
        assert_eq!(decode("A.exe Helper"), Some("A.exe Helper".into()));
        assert_eq!(decode(".exe"), None);
        assert_eq!(decode("test\nname"), None);
        assert_eq!(decode("fake\u{202e}exe"), None);
        assert_eq!(clean(&[0xd800]), None);
        assert_eq!(display_name(Path::new(r"\\server\share\app.exe")), None);
    }

    #[test]
    #[ignore = "Reads localized version resources from Windows executables"]
    fn local_system_apps_have_distinct_display_names() {
        let root = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
        let explorer = display_name(&root.join("explorer.exe")).unwrap();
        let manager = display_name(&root.join(r"System32\taskmgr.exe")).unwrap();
        assert_ne!(explorer, manager);
        assert!(!explorer.eq_ignore_ascii_case("explorer.exe"));
        assert!(!manager.eq_ignore_ascii_case("taskmgr.exe"));
    }
}
