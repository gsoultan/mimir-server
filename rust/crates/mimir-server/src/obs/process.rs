// Copyright (c) 2026 Gembit Soultan Shirazi
// SPDX-License-Identifier: PolyForm-Noncommercial-1.0.0 OR PolyForm-Small-Business-1.0.0 OR LicenseRef-Commercial
//
// This file is part of mimir-server. See the LICENSE and LICENSING.md files
// at the root of this repository.

//! What the system says of this process: client_golang's process
//! collector, from /proc.

use std::fs;

use super::series::single;

/// How many ticks a second /proc counts processor time in, on every Linux.
const TICKS: f64 = 100.0;

/// The process as /proc has it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Process {
    cpu_seconds: f64,
    open_files: f64,
    max_files: f64,
    /// Bytes the machine's network took in and sent, as this process sees
    /// it; `None` where that isn't kept.
    network: Option<(f64, f64)>,
    virtual_bytes: f64,
    max_virtual_bytes: f64,
    resident_bytes: f64,
    started: f64,
}

impl Process {
    /// Reads /proc, which takes a moment: not for a core. `None` where
    /// there is none.
    pub fn read() -> Option<Process> {
        let stat = Stat::parse(&fs::read_to_string("/proc/self/stat").ok()?)?;
        let limits = fs::read_to_string("/proc/self/limits").ok()?;
        let booted = fs::read_to_string("/proc/stat")
            .ok()
            .and_then(|s| booted(&s))?;
        // The one held open to list the others is not counted.
        let open = fs::read_dir("/proc/self/fd")
            .ok()?
            .count()
            .saturating_sub(1);
        Some(Process {
            cpu_seconds: stat.cpu / TICKS,
            open_files: f64::from(u32::try_from(open).unwrap_or(u32::MAX)),
            max_files: limit(&limits, "Max open files"),
            network: fs::read_to_string("/proc/self/net/netstat")
                .ok()
                .and_then(|s| network(&s)),
            virtual_bytes: stat.virtual_bytes,
            max_virtual_bytes: limit(&limits, "Max address space"),
            resident_bytes: resident(&fs::read_to_string("/proc/self/status").ok()?)?,
            started: booted + stat.started / TICKS,
        })
    }

    pub fn write(&self, out: &mut String) {
        single(
            out,
            "process_cpu_seconds_total",
            "Total user and system CPU time spent in seconds.",
            "counter",
            self.cpu_seconds,
        );
        single(
            out,
            "process_max_fds",
            "Maximum number of open file descriptors.",
            "gauge",
            self.max_files,
        );
        if let Some((received, sent)) = self.network {
            single(
                out,
                "process_network_receive_bytes_total",
                "Number of bytes received by the process over the network.",
                "counter",
                received,
            );
            single(
                out,
                "process_network_transmit_bytes_total",
                "Number of bytes sent by the process over the network.",
                "counter",
                sent,
            );
        }
        let gauges = [
            (
                "process_open_fds",
                "Number of open file descriptors.",
                self.open_files,
            ),
            (
                "process_resident_memory_bytes",
                "Resident memory size in bytes.",
                self.resident_bytes,
            ),
            (
                "process_start_time_seconds",
                "Start time of the process since unix epoch in seconds.",
                self.started,
            ),
            (
                "process_virtual_memory_bytes",
                "Virtual memory size in bytes.",
                self.virtual_bytes,
            ),
            (
                "process_virtual_memory_max_bytes",
                "Maximum amount of virtual memory available in bytes.",
                self.max_virtual_bytes,
            ),
        ];
        for (name, help, value) in gauges {
            single(out, name, help, "gauge", value);
        }
    }
}

/// The fields of /proc/self/stat that are read.
#[derive(Debug, PartialEq)]
struct Stat {
    /// Of the process and the kernel for it, in ticks.
    cpu: f64,
    /// Ticks from the machine's start.
    started: f64,
    virtual_bytes: f64,
}

impl Stat {
    fn parse(stat: &str) -> Option<Stat> {
        // The name, in brackets, may hold anything; the third field is the
        // first after it.
        let (_, rest) = stat.rsplit_once(") ")?;
        let fields: Vec<&str> = rest.split_ascii_whitespace().collect();
        let field = |n: usize| fields.get(n.checked_sub(3)?)?.parse::<f64>().ok();
        Some(Stat {
            cpu: field(14)? + field(15)?,
            started: field(22)?,
            virtual_bytes: field(23)?,
        })
    }
}

/// The soft limit called `name` in /proc/self/limits; "unlimited" is the
/// largest there can be, as client_golang has it.
#[allow(clippy::cast_precision_loss)] // Prometheus keeps floats
fn limit(limits: &str, name: &str) -> f64 {
    limits
        .lines()
        .find_map(|line| line.strip_prefix(name)?.split_ascii_whitespace().next())
        .and_then(|soft| soft.parse().ok())
        .unwrap_or(u64::MAX as f64)
}

/// The bytes received and sent, from /proc/self/net/netstat: a line of
/// names and one of values for each group.
fn network(netstat: &str) -> Option<(f64, f64)> {
    let mut lines = netstat.lines().filter_map(|l| l.strip_prefix("IpExt:"));
    let (names, values) = (lines.next()?, lines.next()?);
    let value = |name: &str| {
        let pairs = names.split_whitespace().zip(values.split_whitespace());
        let (_, value) = pairs.into_iter().find(|(n, _)| *n == name)?;
        value.parse::<f64>().ok()
    };
    Some((value("InOctets")?, value("OutOctets")?))
}

/// When the machine started, from /proc/stat.
fn booted(stat: &str) -> Option<f64> {
    let line = stat.lines().find_map(|l| l.strip_prefix("btime "))?;
    line.trim().parse().ok()
}

/// The memory held, from /proc/self/status, which has it in KiB.
fn resident(status: &str) -> Option<f64> {
    let line = status.lines().find_map(|l| l.strip_prefix("VmRSS:"))?;
    let kib: f64 = line.split_ascii_whitespace().next()?.parse().ok()?;
    Some(kib * 1024.0)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn stat_is_read_past_any_name() {
        let line = "42 (a ) b) S 1 42 42 0 -1 4194560 100 0 0 0 250 50 0 0 20 0 9 0 1234 5000000 321 18446744073709551615";
        let want = Stat {
            cpu: 300.0,
            started: 1234.0,
            virtual_bytes: 5_000_000.0,
        };
        assert_eq!(Stat::parse(line), Some(want));
        assert_eq!(Stat::parse("42 (short) S 1"), None);
        assert_eq!(Stat::parse(""), None);
    }

    #[test]
    #[allow(clippy::float_cmp)] // whole numbers
    fn limits_are_read() {
        let limits = "Limit                     Soft Limit           Hard Limit           Units     \n\
                      Max open files            1024                 524288               files     \n\
                      Max address space         unlimited            unlimited            bytes     \n";
        assert_eq!(limit(limits, "Max open files"), 1024.0);
        assert_eq!(
            limit(limits, "Max address space"),
            18_446_744_073_709_551_615.0
        );
        let netstat =
            "TcpExt: A InOctets\nTcpExt: 1 2\nIpExt: A InOctets OutOctets\nIpExt: 3 4 5\n";
        assert_eq!(network(netstat), Some((4.0, 5.0)));
        assert_eq!(network("IpExt: A\nIpExt: 3\n"), None);
        assert_eq!(resident("VmHWM: 9 kB\nVmRSS:\t   12 kB\n"), Some(12288.0));
        assert_eq!(booted("cpu 1 2\nbtime 1700000000\n"), Some(1_700_000_000.0));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn this_process() {
        let p = Process::read().expect("/proc");
        assert!(p.resident_bytes > 1e6 && p.open_files >= 3.0, "{p:?}");
        assert!(
            p.started > 1.6e9 && p.virtual_bytes >= p.resident_bytes,
            "{p:?}"
        );
    }
}
