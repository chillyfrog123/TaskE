//! Only read the embedded local target and custom icon location. Handing
//! arbitrary .lnk files to the shell could resolve remote targets or icons.
use std::{fs::File, io::Read, mem::offset_of, path::Path};
use windows_sys::Win32::UI::Shell::{
    EXP_SZ_ICON_SIG, EXP_SZ_LINK, EXP_SZ_LINK_SIG, SLDF_HAS_ARGS, SLDF_HAS_EXP_ICON_SZ,
    SLDF_HAS_EXP_SZ, SLDF_HAS_ICONLOCATION, SLDF_HAS_ID_LIST, SLDF_HAS_LINK_INFO, SLDF_HAS_NAME,
    SLDF_HAS_RELPATH, SLDF_HAS_WORKINGDIR, SLDF_PREFER_ENVIRONMENT_PATH, SLDF_UNICODE,
};

pub(super) fn read(path: &Path) -> Option<Vec<(String, i32)>> {
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(256 * 1024)
        .read_to_end(&mut bytes)
        .ok()?;
    paths(&bytes)
}

fn u16_at(data: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(data.get(at..at + 2)?.try_into().ok()?) as usize)
}
fn u32_at(data: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(data.get(at..at + 4)?.try_into().ok()?) as usize)
}

fn decode(data: &[u8], unicode: bool) -> Option<String> {
    if unicode {
        let words = data
            .chunks_exact(2)
            .map(|w| u16::from_le_bytes([w[0], w[1]]))
            .take_while(|&w| w != 0);
        char::decode_utf16(words).collect::<Result<_, _>>().ok()
    } else {
        std::str::from_utf8(data.split(|&v| v == 0).next()?)
            .ok()
            .map(str::to_owned)
    }
}

fn local_target(info: &[u8]) -> Option<String> {
    if u32_at(info, 8)? & 1 == 0 {
        return None;
    }
    // LinkInfo structures with an extended header can carry a Unicode
    // LocalBasePath, in addition to the older byte string.
    if u32_at(info, 4)? >= 36 {
        let offset = u32_at(info, 28)?;
        if offset != 0 {
            return decode(info.get(offset..)?, true);
        }
    }
    decode(info.get(u32_at(info, 16)?..)?, false)
}

// Some shortcuts store just an expandable path in ExtraData, with no
// LinkInfo. Keep at most one icon and one target, even on malformed files.
fn expandable_paths(mut data: &[u8]) -> (Option<String>, Option<String>) {
    let (mut icon, mut target) = (None, None);
    while let Some(size) = u32_at(data, 0) {
        if size < 8 || size > data.len() {
            break;
        }
        let block = &data[..size];
        data = &data[size..];
        if size != size_of::<EXP_SZ_LINK>() {
            continue;
        }
        let slot = match u32_at(block, 4).map(|v| v as u32) {
            Some(EXP_SZ_ICON_SIG) if icon.is_none() => &mut icon,
            Some(EXP_SZ_LINK_SIG) if target.is_none() => &mut target,
            _ => continue,
        };
        let wide = offset_of!(EXP_SZ_LINK, swzTarget);
        *slot = decode(&block[wide..], true)
            .filter(|s| !s.is_empty())
            .or_else(|| decode(&block[offset_of!(EXP_SZ_LINK, szTarget)..wide], false));
    }
    (icon, target)
}

fn paths(data: &[u8]) -> Option<Vec<(String, i32)>> {
    const HEADER: usize = 0x4c;
    if u32_at(data, 0)? != HEADER {
        return None;
    }
    let flags = u32_at(data, 0x14)? as i32;
    let index = u32_at(data, 0x38)? as i32;
    let mut rest = data.get(HEADER..)?;
    if flags & SLDF_HAS_ID_LIST != 0 {
        rest = rest.get(2 + u16_at(rest, 0)?..)?
    }
    let mut target = None;
    if flags & SLDF_HAS_LINK_INFO != 0 {
        let (info, next) = rest.split_at_checked(u32_at(rest, 0)?)?;
        target = local_target(info);
        rest = next;
    }
    let unicode = flags & SLDF_UNICODE != 0;
    let mut result = Vec::with_capacity(2);
    // StringData fields, if present, follow in flag order. Skip arguments,
    // working directories and relative paths without interpreting them.
    for field in [
        SLDF_HAS_NAME,
        SLDF_HAS_RELPATH,
        SLDF_HAS_WORKINGDIR,
        SLDF_HAS_ARGS,
        SLDF_HAS_ICONLOCATION,
    ] {
        if flags & field == 0 {
            continue;
        }
        let len = u16_at(rest, 0)? * if unicode { 2 } else { 1 };
        let (field_data, next) = rest.get(2..)?.split_at_checked(len)?;
        if field == SLDF_HAS_ICONLOCATION
            && let Some(path) = decode(field_data, unicode)
        {
            result.push((path, index));
        }
        rest = next;
    }
    let mut expanded = None;
    if flags & (SLDF_HAS_EXP_SZ | SLDF_HAS_EXP_ICON_SZ) != 0 {
        let (icon, relative) = expandable_paths(rest);
        if flags & SLDF_HAS_EXP_ICON_SZ != 0
            && let Some(path) = icon
        {
            result.push((path, index));
        }
        if flags & SLDF_HAS_EXP_SZ != 0 {
            expanded = relative;
        }
    }
    if flags & SLDF_PREFER_ENVIRONMENT_PATH != 0 {
        std::mem::swap(&mut target, &mut expanded);
    }
    result.extend(target.into_iter().chain(expanded).map(|path| (path, 0)));
    Some(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shortcut_prefers_specific_icon_then_embedded_local_target() {
        let mut data = vec![0; 0x4c];
        data[0] = 0x4c;
        data[0x14] = 0xc2;
        data[0x38..0x3c].copy_from_slice(&(-5i32).to_le_bytes());
        let target = b"C:\\App.exe\0";
        let mut info = [0; 28];
        info[0] = (28 + target.len()) as u8;
        info[4] = 28;
        info[8] = 1;
        info[16] = 28;
        data.extend(info);
        data.extend(target);
        let icon = r"C:\Icons\app.dll";
        data.extend((icon.len() as u16).to_le_bytes());
        data.extend(icon.encode_utf16().flat_map(u16::to_le_bytes));
        assert_eq!(
            paths(&data).unwrap(),
            vec![(icon.into(), -5), (r"C:\App.exe".into(), 0)]
        );
        data.pop();
        assert!(paths(&data).is_none());
    }

    #[test]
    fn shortcut_accepts_expandable_icons_and_targets_but_never_arguments() {
        let mut data = vec![0; 0x4c];
        data[0] = 0x4c;
        let flags = SLDF_HAS_ARGS | SLDF_UNICODE | SLDF_HAS_EXP_SZ | SLDF_HAS_EXP_ICON_SZ;
        data[0x14..0x18].copy_from_slice(&flags.to_le_bytes());
        data[0x38] = 7;
        let args = r"C:\Unused.exe";
        data.extend((args.len() as u16).to_le_bytes());
        data.extend(args.encode_utf16().flat_map(u16::to_le_bytes));
        let target = r"%SystemRoot%\explorer.exe";
        let icon = r"%AppData%\Łódź\app.ico";
        for (signature, value) in [(EXP_SZ_LINK_SIG, target), (EXP_SZ_ICON_SIG, icon)] {
            let mut block = [0; size_of::<EXP_SZ_LINK>()];
            block[..4].copy_from_slice(&(size_of::<EXP_SZ_LINK>() as u32).to_le_bytes());
            block[4..8].copy_from_slice(&signature.to_le_bytes());
            let start = offset_of!(EXP_SZ_LINK, swzTarget);
            let buf = value
                .encode_utf16()
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            block[start..start + buf.len()].copy_from_slice(&buf);
            data.extend(block);
        }
        assert_eq!(
            paths(&data).unwrap(),
            vec![(icon.into(), 7), (target.into(), 0)]
        );
        data.pop();
        assert_eq!(paths(&data).unwrap(), vec![(target.into(), 0)]);
    }
}
