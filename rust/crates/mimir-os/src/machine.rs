// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! The machine this runs on.

use std::net::{IpAddr, UdpSocket};
use std::path::Path;

/// The machine's name, "" when it can't be told.
pub fn name() -> String {
    #[cfg(unix)]
    let name = rustix::system::uname()
        .nodename()
        .to_string_lossy()
        .into_owned();
    #[cfg(not(unix))]
    let name = std::env::var("COMPUTERNAME").unwrap_or_default();
    name.trim().to_owned()
}

/// The name of the machine's time zone, such as "Asia/Jakarta", on Windows.
/// `None` elsewhere: /etc/localtime is the zone itself.
pub fn zone() -> Option<String> {
    #[cfg(windows)]
    return iana_time_zone::get_timezone().ok();
    #[cfg(not(windows))]
    None
}

/// Whether an address is one of this machine's own, found out by asking for
/// a port there: a system gives one only at its own addresses. Nothing is
/// sent.
pub fn has_address(ip: IpAddr) -> bool {
    UdpSocket::bind((ip, 0)).is_ok()
}

/// The space of a disk, in bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
}

/// The disk a folder is on. Only Linux is asked: elsewhere a worker's page
/// shows none of its machine's numbers.
pub fn disk(dir: &Path) -> Option<Disk> {
    #[cfg(target_os = "linux")]
    return rustix::fs::statvfs(dir).ok().map(|disk| Disk {
        free: disk.f_bfree.saturating_mul(disk.f_frsize),
        total: disk.f_blocks.saturating_mul(disk.f_frsize),
    });
    #[cfg(not(target_os = "linux"))]
    {
        let _ = dir;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_machine_is_known() {
        assert!(!name().is_empty());
        assert!(has_address(IpAddr::from([127, 0, 0, 1])));
        // Not asked of Windows, for Wine to pass as well: it knows no zone
        // and gives a port at the second address, which is for examples in
        // books and nobody's.
        #[cfg(not(windows))]
        {
            assert_eq!(zone(), None);
            assert!(!has_address(IpAddr::from([203, 0, 113, 7])));
        }
        let disk = disk(&std::env::temp_dir());
        assert_eq!(disk.is_some(), cfg!(target_os = "linux"));
        assert!(disk.is_none_or(|d| d.total > 0 && d.free <= d.total));
    }
}
