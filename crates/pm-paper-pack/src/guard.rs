//! Poll resource limits with bounded external work. Repeated disk probe errors
//! stop the runner. Rejected: blocking indefinitely on filesystem probes.
use crate::{config::Budgets, invalid};
use std::{
    fs, io,
    path::Path,
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

#[derive(Clone, Copy)]
pub struct Probes {
    pub disk: fn(&Path) -> io::Result<u64>,
    pub rss: fn() -> io::Result<u64>,
}

impl Default for Probes {
    fn default() -> Self {
        Self {
            disk: disk_available,
            rss: rss_bytes,
        }
    }
}

#[derive(Default)]
pub struct Guard {
    pub disk_available: Option<u64>,
    pub rss_bytes: Option<u64>,
    disk_failures: u8,
    disk_checked: Option<u64>,
    rss_checked: Option<u64>,
}

impl Guard {
    pub fn check(
        &mut self,
        at_ms: u64,
        state: &Path,
        budgets: &Budgets,
        probes: Probes,
    ) -> Option<&'static str> {
        if self
            .disk_checked
            .is_none_or(|last| at_ms.saturating_sub(last) >= budgets.disk_check_ms)
        {
            self.disk_checked = Some(at_ms);
            match (probes.disk)(state) {
                Ok(bytes) => {
                    self.disk_available = Some(bytes);
                    self.disk_failures = 0;
                    if bytes < budgets.min_free_bytes {
                        return Some("disk_floor");
                    }
                }
                Err(_) => {
                    self.disk_failures = self.disk_failures.saturating_add(1);
                    if self.disk_failures >= 3 {
                        return Some("disk_unknown");
                    }
                }
            }
        }
        if self
            .rss_checked
            .is_none_or(|last| at_ms.saturating_sub(last) >= 10_000)
        {
            self.rss_checked = Some(at_ms);
            self.rss_bytes = (probes.rss)().ok();
            if self
                .rss_bytes
                .is_some_and(|bytes| bytes > budgets.max_rss_bytes)
            {
                return Some("rss_cap");
            }
        }
        None
    }
}

pub fn disk_available(path: &Path) -> io::Result<u64> {
    let mut child = Command::new("df")
        .args(["-P", "-B1", "--"])
        .arg(path)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() => break,
            Ok(Some(_)) => return Err(invalid("df failed")),
            Ok(None) if start.elapsed() < Duration::from_secs(2) => {
                thread::sleep(Duration::from_millis(10))
            }
            result => {
                let _ = child.kill();
                let _ = child.try_wait();
                return Err(result
                    .err()
                    .unwrap_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "df timed out")));
            }
        }
    }
    let output = child.wait_with_output()?;
    let text = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
    // Filesystem names can contain spaces. Find the capacity column first.
    let row = text
        .lines()
        .nth(1)
        .ok_or_else(|| invalid("missing df row"))?;
    let mut prior = None;
    for field in row.split_whitespace() {
        if field
            .strip_suffix('%')
            .is_some_and(|s| s.parse::<u64>().is_ok())
        {
            return prior
                .and_then(|s: &str| s.parse().ok())
                .ok_or_else(|| invalid("invalid df availability"));
        }
        prior = Some(field);
    }
    Err(invalid("invalid df row"))
}

pub fn rss_bytes() -> io::Result<u64> {
    fs::read_to_string("/proc/self/status")?
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))
        .and_then(|value| {
            let mut fields = value.split_whitespace();
            let kib = fields.next()?.parse::<u64>().ok()?;
            (fields.next()? == "kB").then_some(kib)
        })
        .and_then(|kib| kib.checked_mul(1024))
        .ok_or_else(|| invalid("invalid VmRSS"))
}
