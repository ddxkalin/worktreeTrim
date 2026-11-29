use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
pub mod stop;

#[derive(Debug)]
pub struct ProcessRow {
    pub pid: u32,
    pub name: String,
    pub memory_bytes: u64,
    pub cwd: PathBuf,
    pub parent: Option<u32>,
    pub start: u64,
    pub cpu: Option<f32>,
    pub last_observed: bool,
}

#[cfg(unix)]
fn git_path(bytes: &[u8]) -> io::Result<PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    Ok(std::ffi::OsStr::from_bytes(bytes).into())
}

#[cfg(not(unix))]
fn git_path(bytes: &[u8]) -> io::Result<PathBuf> {
    std::str::from_utf8(bytes)
        .map(PathBuf::from)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

fn worktree_paths(output: &[u8]) -> io::Result<Vec<(PathBuf, String)>> {
    let mut paths = Vec::new();
    let mut path = None;
    let mut branch = String::new();
    let mut head = String::new();
    for field in output.split(|&byte| byte == 0) {
        if let Some(bytes) = field.strip_prefix(b"worktree ") {
            path = Some(git_path(bytes)?);
            branch.clear();
            head.clear();
        } else if let Some(name) = field.strip_prefix(b"branch refs/heads/") {
            branch = String::from_utf8_lossy(name).into_owned();
        } else if let Some(commit) = field.strip_prefix(b"HEAD ") {
            head = String::from_utf8_lossy(commit).chars().take(8).collect();
        } else if field == b"bare" {
            path = None;
        } else if field.is_empty()
            && let Some(root) = path.take()
        {
            paths.push((
                root,
                if branch.is_empty() {
                    format!("detached {head}")
                } else {
                    branch.clone()
                },
            ));
        }
    }
    Ok(paths)
}

fn owner<'a>(cwd: &Path, roots: &'a [PathBuf]) -> Option<&'a PathBuf> {
    roots.iter().find(|root| cwd.starts_with(root))
}

pub struct Inventory {
    pub groups: BTreeMap<PathBuf, Vec<ProcessRow>>,
    pub branches: BTreeMap<PathBuf, String>,
    /// Visible processes for which the OS supplied no usable directory.
    pub unavailable_cwd: usize,
}

pub fn snapshot(repos: &[PathBuf]) -> io::Result<Inventory> {
    Ok(Sampler::new(repos)?.sample())
}

pub struct Sampler {
    system: System,
    roots: Vec<PathBuf>,
    branches: BTreeMap<PathBuf, String>,
    previous: HashMap<(u32, u64), (PathBuf, PathBuf)>,
}

impl Sampler {
    pub fn new(repos: &[PathBuf]) -> io::Result<Self> {
        let mut roots = Vec::new();
        let mut branches = BTreeMap::new();
        for repo in repos {
            let output = Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["worktree", "list", "--porcelain", "-z"])
                .output()?;
            if !output.status.success() {
                return Err(io::Error::other(format!(
                    "{}: {}",
                    repo.display(),
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
            }
            for (root, branch) in worktree_paths(&output.stdout)? {
                branches.insert(root.clone(), branch);
                roots.push(root);
            }
        }
        roots.sort();
        roots.dedup();
        roots.sort_by_key(|root| std::cmp::Reverse(root.components().count()));
        let system = System::new().map_err(|e| io::Error::other(format!("{e:?}")))?;
        Ok(Self {
            roots,
            system,
            branches,
            previous: HashMap::new(),
        })
    }

    pub fn sample(&mut self) -> Inventory {
        let mut groups: BTreeMap<_, Vec<ProcessRow>> = self
            .roots
            .iter()
            .cloned()
            .map(|root| (root, Vec::new()))
            .collect();
        self.system.refresh_processes_specifics(
            ProcessesToUpdate::All,
            true,
            ProcessRefreshKind::nothing()
                .without_tasks()
                .with_memory()
                .with_cpu()
                .with_cwd(UpdateKind::Always),
        );
        let mut unavailable_cwd = 0;
        let missing: HashSet<_> = self
            .roots
            .iter()
            .filter(|p| matches!(p.try_exists(), Ok(false)))
            .cloned()
            .collect();
        let mut observed = HashMap::new();
        for (pid, process) in self.system.processes() {
            if pid.as_u32() == std::process::id() {
                continue;
            }
            let cwd = process.cwd().filter(|path| path.is_absolute());
            let identity = (pid.as_u32(), process.start_time());
            let direct = cwd.and_then(|p| {
                owner(p, &self.roots)
                    .filter(|root| !missing.contains(*root))
                    .map(|root| (root, p))
            });
            let historical = self
                .previous
                .get(&identity)
                .filter(|(root, _)| missing.contains(root));
            if cwd.is_none() {
                unavailable_cwd += 1;
            }
            if let Some((root, cwd)) =
                direct.or_else(|| historical.map(|(root, cwd)| (root, cwd.as_path())))
            {
                observed.insert(identity, (root.clone(), cwd.into()));
                groups.get_mut(root).unwrap().push(ProcessRow {
                    pid: pid.as_u32(),
                    name: process.name().to_string_lossy().into_owned(),
                    memory_bytes: process.memory(),
                    cwd: cwd.into(),
                    parent: process.parent().map(|p| p.as_u32()),
                    start: identity.1,
                    last_observed: direct.is_none(),
                    cpu: self
                        .previous
                        .contains_key(&identity)
                        .then(|| process.cpu_usage()),
                });
            }
        }
        for rows in groups.values_mut() {
            rows.sort_by_key(|row| row.pid);
        }
        self.previous = observed;
        Inventory {
            groups,
            branches: self.branches.clone(),
            unavailable_cwd,
        }
    }
}

/// A single observation; callers request it explicitly rather than polling sockets.
pub fn listening_ports() -> io::Result<HashMap<(u32, u64), BTreeSet<u16>>> {
    use netstat2::{AddressFamilyFlags as Family, ProtocolFlags, ProtocolSocketInfo, TcpState};
    let sockets = netstat2::get_sockets_info(Family::IPV4 | Family::IPV6, ProtocolFlags::TCP)
        .map_err(io::Error::other)?;
    let mut ports = HashMap::<_, BTreeSet<_>>::new();
    for socket in sockets {
        if let ProtocolSocketInfo::Tcp(tcp) = socket.protocol_socket_info
            && tcp.state == TcpState::Listen
        {
            for pid in socket.associated_pids {
                ports.entry(pid).or_default().insert(tcp.local_port);
            }
        }
    }
    let pids: Vec<_> = ports.keys().copied().map(sysinfo::Pid::from_u32).collect();
    let mut system = System::new().map_err(|e| io::Error::other(format!("{e:?}")))?;
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        true,
        ProcessRefreshKind::nothing().without_tasks(),
    );
    Ok(ports
        .into_iter()
        .filter_map(|(pid, values)| {
            let process = system.process(sysinfo::Pid::from_u32(pid))?;
            Some(((pid, process.start_time()), values))
        })
        .collect())
}

pub fn command_line(pid: u32, start: u64) -> io::Result<Option<String>> {
    let mut system = System::new().map_err(|e| io::Error::other(format!("{e:?}")))?;
    let pid = sysinfo::Pid::from_u32(pid);
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&[pid]),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::Always),
    );
    Ok(system
        .process(pid)
        .filter(|p| p.start_time() == start && !p.cmd().is_empty())
        .map(|p| {
            p.cmd()
                .iter()
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(" ")
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_paths_and_skip_bare_entries() {
        let bytes = b"worktree repo\0bare\0\0worktree feature a\nb\0detached\0\0";
        assert_eq!(
            worktree_paths(bytes).unwrap(),
            [(PathBuf::from("feature a\nb"), "detached ".into())]
        );
    }

    #[test]
    fn match_components_and_prefer_deepest_root() {
        let roots = ["repo/sub", "repo"].map(PathBuf::from);
        assert_eq!(owner(Path::new("repo/sub/src"), &roots), Some(&roots[0]));
        assert_eq!(owner(Path::new("repo-old/src"), &roots), None);
    }

    #[cfg(unix)]
    #[test]
    fn removed_checkout_keeps_only_the_previously_observed_identity() -> io::Result<()> {
        let tmp = std::env::temp_dir().canonicalize()?;
        let root = tmp.join(format!("wttrim-checkout-{}", std::process::id()));
        std::fs::create_dir(&root)?;
        let mut child = Command::new("sleep").arg("8").current_dir(&root).spawn()?;
        let mut sampler = Sampler::new(&[])?;
        sampler.roots.push(root.clone());
        let snapshot = sampler.sample();
        let row = snapshot.groups[&root]
            .iter()
            .find(|p| p.pid == child.id())
            .unwrap();
        assert!(!row.last_observed);
        std::fs::remove_dir(&root)?;
        assert!(
            sampler.sample().groups[&root]
                .iter()
                .any(|p| p.pid == child.id() && p.last_observed)
        );
        let identity = (child.id(), row.start);
        let evidence = sampler.previous.remove(&identity).unwrap();
        sampler
            .previous
            .insert((identity.0, identity.1 + 1), evidence.clone());
        assert!(sampler.sample().groups[&root].is_empty());
        sampler.previous.insert(identity, evidence);
        child.kill()?;
        child.wait()?;
        assert!(sampler.sample().groups[&root].is_empty());
        Ok(())
    }
}
