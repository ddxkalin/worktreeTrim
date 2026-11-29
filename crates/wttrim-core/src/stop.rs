//! Confirmed, individual-process stop requests. A plan never expands to descendants.
use std::collections::HashSet;
use std::io;
use std::path::PathBuf;
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};

use crate::{Inventory, ProcessRow};

#[cfg(windows)]
pub const OPERATION: &str = "TerminateProcess (forceful)";
#[cfg(not(windows))]
pub const OPERATION: &str = "SIGTERM (request graceful shutdown)";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub root: PathBuf,
    pub pid: u32,
    pub start: u64,
    pub name: String,
    pub cwd: PathBuf,
}

impl Target {
    pub fn from_row(root: PathBuf, row: &ProcessRow) -> Self {
        Self {
            root,
            pid: row.pid,
            start: row.start,
            name: row.name.clone(),
            cwd: row.cwd.clone(),
        }
    }

    fn direct_match(&self, inventory: &Inventory) -> bool {
        inventory.groups.get(&self.root).is_some_and(|rows| {
            rows.iter().any(|r| {
                r.pid == self.pid
                    && r.start == self.start
                    && !r.last_observed
                    && r.cwd == self.cwd
                    && r.name == self.name
            })
        })
    }
}

fn denied(reason: &str) -> io::Error {
    io::Error::other(reason)
}

#[cfg(windows)]
fn creation_time(pid: Pid) -> io::Result<u64> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::{
        GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid.as_u32()) };
    if raw.is_null() {
        return Err(io::Error::last_os_error());
    }
    let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    if unsafe {
        GetProcessTimes(
            handle.as_raw_handle(),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok((u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Name-based protection used by stop validation, exposed so interfaces can
/// explain why a row cannot be marked. Validation additionally protects
/// Gradle daemons by command line.
pub fn protection(name: &str) -> Option<&'static str> {
    let name = name.to_ascii_lowercase();
    let name = name.strip_suffix(".exe").unwrap_or(&name);
    match name {
        "zsh" | "bash" | "fish" | "sh" | "pwsh" | "powershell" | "cmd" => {
            Some("Shell. Stopping it would close a terminal session, so it is protected.")
        }
        "code" | "opencode" | "wttrim" => Some("Editor or agent process. Protected."),
        _ if name.contains("code helper") => Some("Editor or agent process. Protected."),
        "adb" | "dtservicehub" | "tmux" | "ssh-agent" | "docker" | "dockerd" => {
            Some("Shared service that other checkouts may depend on. Protected.")
        }
        _ if name.contains("daemon") => {
            Some("Shared service that other checkouts may depend on. Protected.")
        }
        _ => None,
    }
}

fn check(target: &Target) -> io::Result<()> {
    let mut system = System::new().map_err(|e| io::Error::other(format!("{e:?}")))?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::All,
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    let pid = Pid::from_u32(target.pid);
    let mut ancestor = Some(Pid::from_u32(std::process::id()));
    let mut seen = HashSet::new();
    #[cfg(windows)]
    let target_created = creation_time(pid)?;
    #[cfg(windows)]
    let mut child_created = u64::MAX;
    while let Some(id) = ancestor {
        if id == pid || !seen.insert(id) || target.pid <= 1 {
            return Err(denied("protected monitor, ancestor or system process"));
        }
        // Windows retains the creator PID after its process exits. Once a
        // live ancestor predates the target, the target cannot be any earlier
        // ancestor. Use FILETIME, not sysinfo's whole-second start time.
        #[cfg(windows)]
        {
            let created = creation_time(id)?;
            if created > child_created {
                return Err(denied("monitor ancestor PID was reused"));
            }
            if created < target_created {
                break;
            }
            child_created = created;
        }
        let process = system
            .process(id)
            .ok_or_else(|| denied("monitor ancestry unavailable"))?;
        ancestor = process.parent();
        if ancestor == Some(Pid::from_u32(0)) {
            break;
        }
    }
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cwd(UpdateKind::Always)
            .with_cmd(UpdateKind::Always),
    );
    let p = system
        .process(pid)
        .ok_or_else(|| denied("process exited or is unavailable"))?;
    if p.start_time() == 0
        || p.start_time() != target.start
        || p.name().to_string_lossy() != target.name
    {
        return Err(denied("process identity changed or unavailable"));
    }
    if !target.root.is_dir()
        || !target.cwd.starts_with(&target.root)
        || p.cwd() != Some(target.cwd.as_path())
    {
        return Err(denied("no longer a direct working-directory match"));
    }
    if protection(&target.name).is_some()
        || p.cmd()
            .iter()
            .any(|arg| arg.to_string_lossy().contains("org.gradle.launcher.daemon"))
    {
        return Err(denied("protected shell, editor or shared service"));
    }
    Ok(())
}

struct Handle {
    #[cfg(target_os = "linux")]
    fd: std::os::fd::OwnedFd,
    #[cfg(windows)]
    handle: std::os::windows::io::OwnedHandle,
}

impl Handle {
    fn open(pid: u32) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        return Ok(Self {
            fd: rustix::process::pidfd_open(unix_pid(pid)?, rustix::process::PidfdFlags::empty())?,
        });
        #[cfg(windows)]
        {
            use std::os::windows::io::{FromRawHandle, OwnedHandle};
            use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE};
            // Keep the referenced process object alive until the plan is dropped.
            let raw = unsafe { OpenProcess(PROCESS_TERMINATE, 0, pid) };
            if raw.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self {
                handle: unsafe { OwnedHandle::from_raw_handle(raw) },
            })
        }
        #[cfg(not(any(target_os = "linux", windows)))]
        {
            let _ = pid;
            Ok(Self {})
        }
    }

    fn send(&self, _pid: u32) -> io::Result<()> {
        #[cfg(target_os = "linux")]
        return Ok(rustix::process::pidfd_send_signal(
            &self.fd,
            rustix::process::Signal::TERM,
        )?);
        #[cfg(all(unix, not(target_os = "linux")))]
        return Ok(rustix::process::kill_process(
            unix_pid(_pid)?,
            rustix::process::Signal::TERM,
        )?);
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::System::Threading::TerminateProcess;
            if unsafe { TerminateProcess(self.handle.as_raw_handle(), 1) } == 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
fn unix_pid(pid: u32) -> io::Result<rustix::process::Pid> {
    i32::try_from(pid)
        .ok()
        .filter(|p| *p > 1)
        .and_then(rustix::process::Pid::from_raw)
        .ok_or_else(|| denied("invalid PID"))
}

pub struct StopPlan {
    entries: Vec<(Target, io::Result<Handle>)>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target {
            root: ".".into(),
            cwd: ".".into(),
            pid: std::process::id(),
            start: 1,
            name: "fixture".into(),
        }
    }

    #[test]
    fn monitor_is_protected() {
        assert!(
            check(&target())
                .unwrap_err()
                .to_string()
                .contains("protected")
        );
    }

    #[test]
    fn denied_and_unsupported_operations_remain_skipped() {
        for kind in [io::ErrorKind::PermissionDenied, io::ErrorKind::Unsupported] {
            let plan = StopPlan {
                entries: vec![(target(), Err(io::Error::from(kind)))],
            };
            assert!(plan.lines()[0].starts_with("SKIP:"));
            let results = plan.execute(&[]);
            assert!(results[0].contains(&io::Error::from(kind).to_string()));
        }
    }

    #[test]
    fn historical_or_reused_pid_does_not_match() {
        let t = target();
        let row = ProcessRow {
            pid: t.pid,
            start: t.start,
            name: t.name.clone(),
            cwd: t.cwd.clone(),
            parent: None,
            cpu: None,
            memory_bytes: 0,
            last_observed: true,
        };
        let mut inventory = Inventory {
            groups: [(t.root.clone(), vec![row])].into(),
            branches: Default::default(),
            mains: Default::default(),
            unavailable_cwd: 0,
        };
        assert!(!t.direct_match(&inventory));
        let row = &mut inventory.groups.get_mut(&t.root).unwrap()[0];
        row.last_observed = false;
        row.start += 1;
        assert!(!t.direct_match(&inventory));
    }
}

impl StopPlan {
    pub fn preview(inventory: &Inventory, targets: Vec<Target>) -> Self {
        let mut seen = HashSet::new();
        let entries = targets
            .into_iter()
            .filter(|t| seen.insert(t.pid))
            .map(|t| {
                let handle = if t.direct_match(inventory) {
                    Handle::open(t.pid).and_then(|h| {
                        check(&t)?;
                        Ok(h)
                    })
                } else {
                    Err(denied("missing or historical attribution"))
                };
                (t, handle)
            })
            .collect();
        Self { entries }
    }

    pub fn lines(&self) -> Vec<String> {
        self.entries
            .iter()
            .map(|(t, handle)| {
                format!(
                    "{} · PID {} {:?} · CWD {:?} · worktree {:?}",
                    handle
                        .as_ref()
                        .map_or_else(|e| format!("SKIP: {e}"), |_| OPERATION.into()),
                    t.pid,
                    t.name,
                    t.cwd,
                    t.root
                )
            })
            .collect()
    }

    /// One entry per deduplicated target: `None` when eligible, otherwise the skip reason.
    pub fn statuses(&self) -> Vec<(u32, Option<String>)> {
        self.entries
            .iter()
            .map(|(t, r)| (t.pid, r.as_ref().err().map(|e| e.to_string())))
            .collect()
    }

    pub fn has_eligible_target(&self) -> bool {
        self.entries.iter().any(|(_, result)| result.is_ok())
    }

    pub fn execute(self, repos: &[PathBuf]) -> Vec<String> {
        let inventory = crate::snapshot(repos);
        let attempts: Vec<_> = self
            .entries
            .into_iter()
            .map(|(target, handle)| {
                let result = handle.and_then(|h| {
                    let current = inventory.as_ref().map_err(|e| denied(&e.to_string()))?;
                    if !target.direct_match(current) {
                        return Err(denied("process exited or attribution changed"));
                    }
                    check(&target)?;
                    h.send(target.pid)
                });
                (target, result)
            })
            .collect();
        let sent: Vec<_> = attempts
            .iter()
            .filter(|(_, r)| r.is_ok())
            .map(|(t, _)| Pid::from_u32(t.pid))
            .collect();
        let after = if sent.is_empty() {
            None
        } else {
            std::thread::sleep(std::time::Duration::from_millis(350));
            System::new().ok().map(|mut sys| {
                sys.refresh_processes_specifics(
                    ProcessesToUpdate::Some(&sent),
                    true,
                    ProcessRefreshKind::nothing().without_tasks(),
                );
                sys
            })
        };
        attempts
            .into_iter()
            .map(|(t, result)| {
                let outcome = match (result, &after) {
                    (Err(e), _) => format!("skipped/failed: {e}"),
                    (Ok(()), None) => "request sent; status unavailable".into(),
                    (Ok(()), Some(sys)) => match sys.process(Pid::from_u32(t.pid)) {
                        Some(p)
                            if p.start_time() == t.start
                                && p.status() != sysinfo::ProcessStatus::Zombie =>
                        {
                            "request sent; still present after 350 ms".into()
                        }
                        _ => "request sent; no longer observed running".into(),
                    },
                };
                format!("PID {} {:?}: {outcome}", t.pid, t.name)
            })
            .collect()
    }
}
