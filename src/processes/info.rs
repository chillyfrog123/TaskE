//! Additional fields fetched only when the user requests process details.
use super::actions;
use std::{
    mem::size_of_val,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::{null, null_mut},
};
use windows_sys::{
    Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation},
    Win32::{
        Foundation::{HANDLE, UNICODE_STRING},
        Security::{GetTokenInformation, LookupAccountSidW, TOKEN_QUERY, TOKEN_USER, TokenUser},
        System::{
            SystemInformation::{
                IMAGE_FILE_MACHINE_AMD64, IMAGE_FILE_MACHINE_ARM, IMAGE_FILE_MACHINE_ARM64,
                IMAGE_FILE_MACHINE_ARMNT, IMAGE_FILE_MACHINE_I386, IMAGE_FILE_MACHINE_UNKNOWN,
            },
            Threading::{IsWow64Process2, OpenProcessToken},
        },
    },
};

#[derive(Clone, Debug, Default)]
pub struct Details {
    pub command: Option<String>,
    pub user: Option<String>,
    pub architecture: Option<String>,
}

pub fn details(pid: u32, created: u64) -> Result<Details, String> {
    // All queries use the same creation-checked handle. Individual fields
    // may be unavailable even when Windows permits limited process queries.
    let process = actions::open(pid, created, 0)?;
    let handle = process.as_raw_handle();
    Ok(Details {
        command: command(handle),
        user: owner(handle),
        architecture: architecture(handle),
    })
}

fn command(handle: HANDLE) -> Option<String> {
    // Class 60 returns the command line in our own buffer. The buffer can
    // hold the largest counted UNICODE_STRING plus its descriptor.
    let mut buffer = vec![0u64; 8194];
    let mut written = 0;
    let capacity = size_of_val(buffer.as_slice()) as u32;
    let status = unsafe {
        NtQueryInformationProcess(
            handle,
            ProcessCommandLineInformation,
            buffer.as_mut_ptr().cast(),
            capacity,
            &mut written,
        )
    };
    if status != 0 || written > capacity || (written as usize) < size_of::<UNICODE_STRING>() {
        return None;
    }
    // SAFETY: the aligned output includes the entire descriptor. Only
    // dereference storage within our allocation, never the supplied pointer.
    let value = unsafe { buffer.as_ptr().cast::<UNICODE_STRING>().read() };
    let start = (value.Buffer as usize).checked_sub(buffer.as_ptr() as usize)?;
    let len = value.Length as usize;
    if start < size_of::<UNICODE_STRING>()
        || !start.is_multiple_of(2)
        || len == 0
        || !len.is_multiple_of(2)
        || value.Length > value.MaximumLength
        || start.checked_add(len)? > written as usize
    {
        return None;
    }
    let words = unsafe {
        std::slice::from_raw_parts(buffer.as_ptr().cast::<u16>().add(start / 2), len / 2)
    };
    Some(String::from_utf16_lossy(words))
}

fn owner(handle: HANDLE) -> Option<String> {
    let mut token = null_mut();
    if unsafe { OpenProcessToken(handle, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    // TOKEN_USER and a SID (SECURITY_MAX_SID_SIZE is 68 bytes).
    let mut storage = [0u64; 16];
    let mut len = 0;
    if unsafe {
        GetTokenInformation(
            token.as_raw_handle(),
            TokenUser,
            storage.as_mut_ptr().cast(),
            size_of_val(&storage) as u32,
            &mut len,
        )
    } == 0
        || (len as usize) < size_of::<TOKEN_USER>()
    {
        return None;
    }
    // SAFETY: GetTokenInformation succeeded and the SID remains in storage
    // until the following account lookup has completed.
    let sid = unsafe { storage.as_ptr().cast::<TOKEN_USER>().read().User.Sid };
    let mut user = [0u16; 512];
    let mut domain = [0u16; 512];
    let mut user_len = user.len() as u32;
    let mut domain_len = domain.len() as u32;
    let mut usage = 0;
    if unsafe {
        LookupAccountSidW(
            null(),
            sid,
            user.as_mut_ptr(),
            &mut user_len,
            domain.as_mut_ptr(),
            &mut domain_len,
            &mut usage,
        )
    } == 0
        || user_len == 0
    {
        return None;
    }
    let account = String::from_utf16_lossy(user.get(..user_len as usize)?);
    if domain_len == 0 {
        return Some(account);
    }
    let domain = String::from_utf16_lossy(domain.get(..domain_len as usize)?);
    Some(format!(r"{domain}\{account}"))
}

fn architecture(handle: HANDLE) -> Option<String> {
    let mut process = 0;
    let mut native = 0;
    if unsafe { IsWow64Process2(handle, &mut process, &mut native) } == 0 {
        return None;
    }
    let machine = if process == IMAGE_FILE_MACHINE_UNKNOWN {
        native
    } else {
        process
    };
    Some(
        match machine {
            IMAGE_FILE_MACHINE_I386 => "x86",
            IMAGE_FILE_MACHINE_AMD64 => "x64",
            IMAGE_FILE_MACHINE_ARMNT | IMAGE_FILE_MACHINE_ARM => "ARM",
            IMAGE_FILE_MACHINE_ARM64 => "ARM64",
            _ => return None,
        }
        .into(),
    )
}
