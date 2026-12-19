//! Read-only system image names for processes without a query handle.
use super::{query, record};
use std::{
    collections::HashMap, ffi::OsString, mem::size_of_val, os::windows::ffi::OsStringExt,
    path::PathBuf, ptr::null_mut,
};
use windows_sys::{
    Wdk::System::SystemInformation::NtQuerySystemInformation,
    Win32::{
        Foundation::UNICODE_STRING,
        Storage::FileSystem::{GetLogicalDrives, QueryDosDeviceW},
    },
};

const SYSTEM_PROCESS_ID_INFORMATION: i32 = 88;
#[repr(C)]
struct ImageInfo {
    pid: usize,
    image: UNICODE_STRING,
}

fn image(pid: u32, buffer: &mut [u16]) -> Option<&[u16]> {
    let mut info = ImageInfo {
        pid: pid as usize,
        image: UNICODE_STRING {
            Length: 0,
            MaximumLength: u16::try_from(size_of_val(buffer)).ok()?,
            Buffer: buffer.as_mut_ptr(),
        },
    };
    // SAFETY: ImageInfo and its counted UTF-16 storage stay live for the call.
    let status = unsafe {
        NtQuerySystemInformation(
            SYSTEM_PROCESS_ID_INFORMATION,
            (&raw mut info).cast(),
            size_of::<ImageInfo>() as u32,
            null_mut(),
        )
    };
    let len = info.image.Length;
    if status != 0
        || info.image.Buffer != buffer.as_mut_ptr()
        || len == 0
        || !len.is_multiple_of(2)
        || len > info.image.MaximumLength
    {
        return None;
    }
    buffer.get(..usize::from(len / 2))
}

fn drives() -> Vec<(u16, Vec<u16>)> {
    let mask = unsafe { GetLogicalDrives() };
    let mut buffer = [0u16; 1024];
    let mut drives = Vec::new();
    for i in 0..26 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = u16::from(b'A') + i;
        let drive = [letter, b':' as u16, 0];
        let len =
            unsafe { QueryDosDeviceW(drive.as_ptr(), buffer.as_mut_ptr(), buffer.len() as u32) }
                as usize;
        // The first entry in the MULTI_SZ is the current device mapping.
        if let Some(end) = buffer[..len].iter().position(|&w| w == 0)
            && end != 0
        {
            drives.push((letter, buffer[..end].to_vec()));
        }
    }
    drives
}

fn translate(name: &[u16], drives: &[(u16, Vec<u16>)]) -> Option<PathBuf> {
    for (letter, prefix) in drives {
        if let Some(rest) = name.strip_prefix(prefix.as_slice())
            && rest.first() == Some(&(b'\\' as u16))
            && !rest.contains(&0)
        {
            let mut path = OsString::from_wide(&[*letter, b':' as u16]);
            path.push(OsString::from_wide(rest));
            return Some(path.into());
        }
    }
    None
}

/// The system image-name listing takes only a PID. Check all candidates
/// against one subsequent snapshot so a recycled PID cannot redirect a row.
pub(super) fn listed(
    ids: impl IntoIterator<Item = (u32, u64)>,
    scratch: &mut Vec<u64>,
) -> HashMap<u32, PathBuf> {
    let drives = drives();
    let mut buffer = vec![0u16; 32_767];
    let mut pending = HashMap::new();
    for (pid, created) in ids {
        if pid > 4
            && created != 0
            && let Some(path) = image(pid, &mut buffer).and_then(|name| translate(name, &drives))
        {
            pending.insert(pid, (created, path));
        }
    }
    let mut verified = HashMap::new();
    if !pending.is_empty()
        && let Ok(mut bytes) = query(scratch)
    {
        while let Ok((header, _, _)) = record(bytes) {
            if let Ok(pid) = u32::try_from(header.pid)
                && let Some((created, path)) = pending.remove(&pid)
                && created == header.created
            {
                verified.insert(pid, path);
            }
            if header.next == 0 || pending.is_empty() {
                break;
            }
            bytes = &bytes[header.next as usize..];
        }
    }
    verified
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_device_prefixes_are_mapped() {
        let wide = |s: &str| s.encode_utf16().collect::<Vec<_>>();
        let drives = [(b'C' as u16, wide(r"\Device\HarddiskVolume1"))];
        assert_eq!(
            translate(&wide(r"\Device\HarddiskVolume1\Łódź\app.exe"), &drives),
            Some(PathBuf::from(r"C:\Łódź\app.exe"))
        );
        assert!(translate(&wide(r"\Device\HarddiskVolume10\app.exe"), &drives).is_none());
        assert!(translate(&wide(r"\Device\Mup\app.exe"), &drives).is_none());
    }
}
