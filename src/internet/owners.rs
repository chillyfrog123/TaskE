use std::{
    collections::HashMap,
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    ptr::null_mut,
};
use windows_sys::Win32::{
    NetworkManagement::IpHelper::*,
    Networking::WinSock::{AF_INET, AF_INET6, AF_UNSPEC},
};

type Map<K> = HashMap<K, Option<String>>;
fn associate<K: std::hash::Hash + Eq>(map: &mut Map<K>, key: K, id: Option<String>) {
    map.entry(key)
        .and_modify(|old| {
            if *old != id {
                *old = None
            }
        })
        .or_insert(id);
}
fn addresses() -> Option<Map<IpAddr>> {
    let mut table = null_mut();
    let mut out = HashMap::new();
    // Windows owns the trailing array until FreeMibTable. Copy only address and GUID.
    unsafe {
        if GetUnicastIpAddressTable(AF_UNSPEC, &mut table) != 0 {
            return None;
        }
        for row in std::slice::from_raw_parts(
            (&raw const (*table).Table).cast::<MIB_UNICASTIPADDRESS_ROW>(),
            (*table).NumEntries as usize,
        ) {
            let ip = match row.Address.si_family {
                AF_INET => IpAddr::V4(Ipv4Addr::from(
                    row.Address.Ipv4.sin_addr.S_un.S_addr.to_ne_bytes(),
                )),
                AF_INET6 => IpAddr::V6(Ipv6Addr::from(row.Address.Ipv6.sin6_addr.u.Byte)),
                _ => continue,
            };
            let mut g = std::mem::zeroed();
            if ConvertInterfaceLuidToGuid(&row.InterfaceLuid, &mut g) == 0 {
                associate(
                    &mut out,
                    ip.to_canonical(),
                    Some(format!(
                        "{:08x}{:04x}{:04x}{:02x?}",
                        g.data1, g.data2, g.data3, g.data4
                    )),
                );
            }
        }
        FreeMibTable(table.cast());
    }
    Some(out)
}
pub(super) fn owners() -> Option<Map<u32>> {
    let local = addresses()?;
    let mut out = HashMap::new();
    let mut add = |pid, ip: IpAddr, state| {
        let ip = ip.to_canonical();
        if state == 5 && !ip.is_loopback() && pid != 0 {
            associate(&mut out, pid, local.get(&ip).cloned().flatten());
        }
    };
    let mut buf = vec![0u32; 4096];
    for family in [AF_INET, AF_INET6] {
        let mut size = (buf.len() * 4) as u32;
        loop {
            let code = unsafe {
                GetExtendedTcpTable(
                    buf.as_mut_ptr().cast(),
                    &mut size,
                    0,
                    family.into(),
                    TCP_TABLE_OWNER_PID_CONNECTIONS,
                    0,
                )
            };
            if code == 0 {
                break;
            }
            if code != 122 || size > 64 * 1024 * 1024 || size as usize <= buf.len() * 4 {
                return None;
            }
            buf.resize((size as usize).div_ceil(4), 0);
            size = (buf.len() * 4) as u32;
        }
        // Both OWNER_PID tables have a DWORD count followed by 4-byte aligned rows.
        let n = buf[0] as usize;
        let rows = &buf[1..];
        if family == AF_INET {
            if n > std::mem::size_of_val(rows) / size_of::<MIB_TCPROW_OWNER_PID>() {
                return None;
            }
            for r in unsafe {
                std::slice::from_raw_parts(rows.as_ptr().cast::<MIB_TCPROW_OWNER_PID>(), n)
            } {
                add(
                    r.dwOwningPid,
                    IpAddr::from(r.dwLocalAddr.to_ne_bytes()),
                    r.dwState,
                );
            }
        } else {
            if n > std::mem::size_of_val(rows) / size_of::<MIB_TCP6ROW_OWNER_PID>() {
                return None;
            }
            for r in unsafe {
                std::slice::from_raw_parts(rows.as_ptr().cast::<MIB_TCP6ROW_OWNER_PID>(), n)
            } {
                add(r.dwOwningPid, IpAddr::from(r.ucLocalAddr), r.dwState);
            }
        }
    }
    Some(out)
}
#[test]
fn ambiguous_connections_are_excluded() {
    let mut map = HashMap::new();
    for id in ["wifi", "eth", "wifi"] {
        associate(&mut map, 42, Some(id.into()));
    }
    assert_eq!(map[&42], None);
}
#[test]
#[ignore = "requires access to host TCP tables"]
fn read_live_tables() {
    assert!(owners().is_some());
}
