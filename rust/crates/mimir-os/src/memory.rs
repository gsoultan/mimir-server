// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! How much memory there is: the machine's, and what of it the control
//! groups this process is in let it have. A container is such a group, and
//! so is a systemd service with `MemoryMax`. Both are 0 outside Linux.

use std::path::{Component, Path, PathBuf};

/// The machine's memory in bytes, or 0 where it can't be read.
pub fn machine() -> i64 {
    Places::system().machine()
}

/// The most the groups this process is in let it use, in bytes, or 0
/// without a limit. Above it a process is ended (`memory.max`) or slowed
/// down to a crawl (`memory.high`).
pub fn limit() -> i64 {
    Places::system().limit()
}

/// The limit when there is one, else the machine's memory; 0 when neither
/// is known.
pub fn total() -> i64 {
    match limit() {
        0 => machine(),
        n => n,
    }
}

/// Where the sizes are read; tests move them.
struct Places<'a> {
    /// The groups, as folders.
    groups: &'a Path,
    /// Which of them this process is in.
    own: &'a Path,
    meminfo: &'a Path,
}

impl Places<'_> {
    fn system() -> Places<'static> {
        Places {
            groups: Path::new("/sys/fs/cgroup"),
            own: Path::new("/proc/self/cgroup"),
            meminfo: Path::new("/proc/meminfo"),
        }
    }

    fn machine(&self) -> i64 {
        std::fs::read_to_string(self.meminfo)
            .unwrap_or_default()
            .lines()
            .find_map(|line| line.strip_prefix("MemTotal:"))
            .and_then(|kb| kb.trim().trim_end_matches("kB").trim().parse::<i64>().ok())
            .and_then(|kb| kb.checked_mul(1024))
            .unwrap_or(0)
    }

    fn limit(&self) -> i64 {
        let own = std::fs::read_to_string(self.own).unwrap_or_default();
        // Version 1 says "no limit" with a number near the largest one,
        // and version 2 with "max", which is no number.
        let most = match self.machine() {
            0 => 1 << 60,
            n => n,
        };
        let new = (self.groups.to_owned(), group(&own, |of| of.is_empty()));
        let old = (
            self.groups.join("memory"),
            group(&own, |of| of.split(',').any(|c| c == "memory")),
        );
        [
            (new, &["memory.max", "memory.high"][..]),
            (old, &["memory.limit_in_bytes"][..]),
        ]
        .into_iter()
        .flat_map(|((root, own), files)| on_the_way_up(&root, &own, files))
        .filter(|n| (1..most).contains(n))
        .min()
        .unwrap_or(0)
    }
}

/// The group that a line of `/proc/self/cgroup` with these controllers
/// names, such as `system.slice/mimir-server.service`. Lines read
/// `4:memory:/a/b`, and `0::/a/b` in version 2.
fn group(own: &str, controllers: impl Fn(&str) -> bool) -> PathBuf {
    let path = own
        .lines()
        .find_map(|line| {
            let (_, rest) = line.split_once(':')?;
            let (of, path) = rest.split_once(':')?;
            controllers(of).then_some(path)
        })
        .unwrap_or_default();
    let parts = Path::new(path.trim_start_matches('/'));
    // One that lies outside what this process can see, such as `/../other`,
    // leaves only the top.
    if parts
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        parts.to_owned()
    } else {
        PathBuf::new()
    }
}

/// The numbers in `files` of a group and of every group that holds it. In
/// a container, the names of the groups are often those of its host while
/// its own is at the top: the ones that aren't there are passed over.
fn on_the_way_up(root: &Path, own: &Path, files: &[&str]) -> Vec<i64> {
    own.ancestors()
        .flat_map(|group| files.iter().map(move |f| root.join(group).join(f)))
        .filter_map(|file| std::fs::read_to_string(file).ok()?.trim().parse().ok())
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// A folder with groups in it, taken away at the end.
    struct Groups(PathBuf);

    impl Groups {
        fn new(name: &str, own: &str) -> Groups {
            let name = format!("mimir-groups-{name}-{}", std::process::id());
            let groups = Groups(std::env::temp_dir().join(name));
            groups.write("own", own);
            groups.write("meminfo", "MemFree: 1 kB\nMemTotal:       16777216 kB\n");
            groups
        }

        fn write(&self, file: &str, text: &str) {
            let file = self.0.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }

        fn limit(&self) -> i64 {
            Places {
                groups: &self.0,
                own: &self.0.join("own"),
                meminfo: &self.0.join("meminfo"),
            }
            .limit()
        }
    }

    impl Drop for Groups {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const GIB: i64 = 1 << 30;

    #[test]
    fn a_container_is_the_group_at_the_top() {
        let c = Groups::new("container", "0::/\n");
        assert_eq!(c.limit(), 0);
        c.write("memory.max", "max\n");
        assert_eq!(c.limit(), 0);
        c.write("memory.max", "4294967296\n");
        assert_eq!(c.limit(), 4 * GIB);
        // More than the machine has is no limit.
        c.write("memory.max", "17179869184\n");
        assert_eq!(c.limit(), 0);
    }

    /// `MemoryMax=` is written on the service's own group, and one of a
    /// slice on a group that holds it.
    #[test]
    fn a_service_has_the_least_of_the_groups_it_is_in() {
        let s = Groups::new("service", "0::/system.slice/mimir-server.service\n");
        s.write("system.slice/mimir-server.service/memory.max", "max\n");
        assert_eq!(s.limit(), 0);
        s.write("system.slice/memory.max", "4294967296\n");
        assert_eq!(s.limit(), 4 * GIB);
        s.write(
            "system.slice/mimir-server.service/memory.max",
            "2147483648\n",
        );
        s.write("other.slice/memory.max", "1073741824\n");
        assert_eq!(s.limit(), 2 * GIB);
        s.write(
            "system.slice/mimir-server.service/memory.high",
            "1610612736\n",
        );
        assert_eq!(s.limit(), 3 * GIB / 2);
    }

    #[test]
    fn the_older_groups_are_read_too() {
        let own = "5:cpu,cpuacct:/a\n4:hugetlb,memory:/system.slice/m.service\n0::/\n";
        let s = Groups::new("older", own);
        s.write("memory/memory.limit_in_bytes", "9223372036854771712\n");
        assert_eq!(s.limit(), 0);
        s.write(
            "memory/system.slice/m.service/memory.limit_in_bytes",
            "2147483648\n",
        );
        assert_eq!(s.limit(), 2 * GIB);
        // A container sees its host's names, and its own group at the top.
        let c = Groups::new("older-container", "4:memory:/docker/0123\n");
        c.write("memory/memory.limit_in_bytes", "3221225472\n");
        assert_eq!(c.limit(), 3 * GIB);
    }

    #[test]
    fn a_group_out_of_sight_leaves_the_top() {
        let s = Groups::new("outside", "0::/../../other\n");
        s.write("memory.max", "1073741824\n");
        assert_eq!(s.limit(), GIB);
        // Nothing to read: no limit.
        let none = Groups::new("none", "");
        assert_eq!(none.limit(), 0);
    }

    #[test]
    fn this_machine_has_memory() {
        assert_eq!(machine() > 0, cfg!(target_os = "linux"));
        assert!(limit() >= 0 && total() <= machine());
        assert_eq!(total() > 0, machine() > 0);
    }
}
