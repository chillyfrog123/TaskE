use semver::Version;
use serde::Deserialize;
use std::{
    ffi::c_void,
    ptr::{null, null_mut},
};
use windows_sys::{Win32::Networking::WinHttp::*, core::w};

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    prerelease: bool,
    draft: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
}

// The public repository also hosts LauncheR and TaskE-vX.Y.Z plugin manifests.
fn latest(bytes: &[u8]) -> Result<Option<Version>, &'static str> {
    let releases: Vec<Release> =
        serde_json::from_slice(bytes).map_err(|_| "GitHub returned an unreadable release list.")?;
    // A withdrawn release keeps its tag but has no downloadable binary.
    Ok(releases
        .into_iter()
        .filter_map(|r| {
            let version = Version::parse(r.tag_name.strip_prefix("TaskE-")?).ok()?;
            if r.draft || r.prerelease || !version.pre.is_empty() || !version.build.is_empty() {
                return None;
            }
            let zip = format!("TaskE-{version}-win-x64.zip");
            r.assets
                .iter()
                .any(|a| a.state == "uploaded" && (a.name == zip || a.name == "TaskE.exe"))
                .then_some(version)
        })
        .max())
}

const NETWORK: &str = "Couldn’t reach GitHub. Check your connection and try again.";
struct Handle(*mut c_void);
impl Handle {
    fn new(raw: *mut c_void) -> Result<Self, &'static str> {
        if raw.is_null() {
            Err(NETWORK)
        } else {
            Ok(Self(raw))
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        unsafe {
            WinHttpCloseHandle(self.0);
        }
    }
}

pub(super) fn check() -> Result<Option<Version>, &'static str> {
    // Synchronous WinHTTP handles live only on the background worker. Keep the
    // connection and session alive until the request and its response are done.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            w!("TaskE"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.0, 5000, 5000, 5000, 8000) == 0 {
            return Err(NETWORK);
        }
        let connection = Handle::new(WinHttpConnect(session.0, w!("api.github.com"), 443, 0))?;
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            w!("GET"),
            w!("/repos/chillyfrog123/LauncheR-Plugins/releases?per_page=100"),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSendRequest(request.0, null(), 0, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return Err(NETWORK);
        }
        let mut status = 0u32;
        let mut size = size_of::<u32>() as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            std::ptr::from_mut(&mut status).cast(),
            &mut size,
            null_mut(),
        ) == 0
        {
            return Err(NETWORK);
        }
        match status {
            200 => (),
            403 | 429 => return Err("GitHub limited update checks. Try again later."),
            _ => return Err("GitHub releases are unavailable. Try again later."),
        }
        let mut bytes = Vec::new();
        let mut buf = [0u8; 16384];
        loop {
            let mut n = 0;
            if WinHttpReadData(request.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n) == 0 {
                return Err(NETWORK);
            }
            if n == 0 {
                return latest(&bytes);
            }
            if bytes.len() + n as usize > 4 * 1024 * 1024 {
                return Err("GitHub’s release list is too large.");
            }
            bytes.extend_from_slice(&buf[..n as usize]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str) -> serde_json::Value {
        json!({"tag_name":tag, "draft":false, "prerelease":false,
            "assets":[{"state":"uploaded","name":"TaskE.exe"}]})
    }

    #[test]
    fn selects_highest_stable_app_with_a_windows_asset() {
        let mut rows = [
            "TaskE-0.6.10",
            "TaskE-0.6.9",
            "LauncheR-2.0.0",
            "TaskE-v1.0.0",
            "TaskE-1.0.0-rc.1",
            "TaskE-2.0.0",
            "TaskE-3.0.0",
            "TaskE-4.0.0",
            "TaskE-5.0.0",
            "TaskE-6.0.0/path",
        ]
        .map(release);
        rows[0]["assets"][0]["name"] = json!("TaskE-0.6.10-win-x64.zip");
        rows[5]["draft"] = json!(true);
        rows[6]["prerelease"] = json!(true);
        rows[7]["assets"][0]["state"] = json!("starter");
        rows[8]["assets"][0]["name"] = json!("TaskE.json");
        assert_eq!(
            latest(&serde_json::to_vec(&rows).unwrap()),
            Ok(Some(Version::new(0, 6, 10)))
        );
    }

    #[test]
    fn withdrawn_downloads_and_broken_feeds_are_distinct() {
        let mut withdrawn = release("TaskE-0.6.3");
        withdrawn["assets"] = json!([]);
        assert_eq!(
            latest(&serde_json::to_vec(&[withdrawn, release("TaskE-v1.0.0")]).unwrap()),
            Ok(None)
        );
        for data in [b"{}".as_slice(), b"offline", b"[{}]"] {
            assert!(latest(data).is_err());
        }
    }

    #[test]
    #[ignore = "requires access to the public GitHub API"]
    fn live_feed() {
        eprintln!("Latest TaskE: {:?}", check().unwrap());
    }
}
