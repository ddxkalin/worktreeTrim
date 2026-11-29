use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System, UpdateKind};
pub mod resources;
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
    /// Each worktree root mapped to its repository's main worktree.
    pub mains: BTreeMap<PathBuf, PathBuf>,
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
    mains: BTreeMap<PathBuf, PathBuf>,
    previous: HashMap<(u32, u64), (PathBuf, PathBuf)>,
}

impl Sampler {
    pub fn new(repos: &[PathBuf]) -> io::Result<Self> {
        let (sampler, mut errors) = Self::build(repos);
        match errors.pop() {
            Some(e) => Err(e),
            None => sampler,
        }
    }

    /// Like `new`, but skips repositories Git cannot read and reports them.
    /// Used when watching many discovered repositories.
    pub fn watch(repos: &[PathBuf]) -> io::Result<(Self, Vec<io::Error>)> {
        let (sampler, errors) = Self::build(repos);
        Ok((sampler?, errors))
    }

    fn build(repos: &[PathBuf]) -> (io::Result<Self>, Vec<io::Error>) {
        let mut roots = Vec::new();
        let mut branches = BTreeMap::new();
        let mut mains = BTreeMap::new();
        let mut errors = Vec::new();
        for repo in repos {
            let output = match Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["worktree", "list", "--porcelain", "-z"])
                .output()
            {
                Ok(o) => o,
                Err(e) => {
                    errors.push(e);
                    continue;
                }
            };
            if !output.status.success() {
                errors.push(io::Error::other(format!(
                    "{}: {}",
                    repo.display(),
                    String::from_utf8_lossy(&output.stderr).trim()
                )));
                continue;
            }
            match worktree_paths(&output.stdout) {
                Ok(list) => {
                    let main = list.first().map(|(r, _)| r.clone());
                    for (root, branch) in list {
                        if let Some(main) = &main {
                            mains.insert(root.clone(), main.clone());
                        }
                        branches.insert(root.clone(), branch);
                        roots.push(root);
                    }
                }
                Err(e) => errors.push(e),
            }
        }
        roots.sort();
        roots.dedup();
        roots.sort_by_key(|root| std::cmp::Reverse(root.components().count()));
        let system = System::new().map_err(|e| io::Error::other(format!("{e:?}")));
        (
            system.map(|system| Self {
                roots,
                system,
                branches,
                mains,
                previous: HashMap::new(),
            }),
            errors,
        )
    }

    /// Total and used physical memory in bytes.
    pub fn machine_memory(&mut self) -> (u64, u64) {
        self.system.refresh_memory();
        (self.system.total_memory(), self.system.used_memory())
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
            mains: self.mains.clone(),
            unavailable_cwd,
        }
    }
}

/// Git repositories at or below the chosen locations, at most `depth` folders
/// deep. Symlinks are not followed, hidden and dependency folders are skipped,
/// and the walk does not descend into a repository once found. Linked
/// worktrees (a `.git` file) are included; the sampler deduplicates them
/// through their repository's worktree list.
pub fn discover_repositories(
    locations: &[PathBuf],
    depth: usize,
    excluded: &[PathBuf],
) -> Vec<PathBuf> {
    let skip = |p: &Path| excluded.iter().any(|x| p.starts_with(x));
    let mut found = BTreeSet::new();
    for location in locations {
        let mut stack = vec![(location.clone(), 0usize)];
        while let Some((dir, d)) = stack.pop() {
            if skip(&dir) {
                continue;
            }
            if dir.join(".git").exists() {
                found.insert(dir);
                continue;
            }
            if d >= depth {
                continue;
            }
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                if name.starts_with('.')
                    || matches!(name.as_ref(), "node_modules" | "target" | "Library")
                {
                    continue;
                }
                if entry.file_type().is_ok_and(|t| t.is_dir()) {
                    stack.push((entry.path(), d + 1));
                }
            }
        }
    }
    found.into_iter().collect()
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

/// True for `NAME=value` arguments. When a process rewrites its title, some
/// platforms expose the environment block after the arguments; wttrim never
/// displays environment variables, so the command line ends there.
fn looks_like_env(arg: &str) -> bool {
    arg.split_once('=').is_some_and(|(key, _)| {
        key.starts_with(|c: char| c.is_ascii_uppercase())
            && key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
    })
}

fn visible_args(cmd: &[std::ffi::OsString]) -> impl Iterator<Item = std::borrow::Cow<'_, str>> {
    cmd.iter()
        .map(|s| s.to_string_lossy())
        .enumerate()
        .take_while(|(i, a)| *i == 0 || !looks_like_env(a))
        .map(|(_, a)| a)
}

/// Command lines for several identities in one process-table read.
pub fn command_lines(ids: &[(u32, u64)]) -> io::Result<HashMap<(u32, u64), String>> {
    let mut system = System::new().map_err(|e| io::Error::other(format!("{e:?}")))?;
    let pids: Vec<_> = ids
        .iter()
        .map(|(pid, _)| sysinfo::Pid::from_u32(*pid))
        .collect();
    system.refresh_processes_specifics(
        ProcessesToUpdate::Some(&pids),
        true,
        ProcessRefreshKind::nothing()
            .without_tasks()
            .with_cmd(UpdateKind::Always),
    );
    Ok(ids
        .iter()
        .filter_map(|&(pid, start)| {
            let p = system.process(sysinfo::Pid::from_u32(pid))?;
            (p.start_time() == start && !p.cmd().is_empty()).then(|| {
                let cmd = visible_args(p.cmd()).collect::<Vec<_>>().join(" ");
                ((pid, start), cmd)
            })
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
            visible_args(p.cmd())
                .map(|s| format!("{s:?}"))
                .collect::<Vec<_>>()
                .join(" ")
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_stop_at_environment_assignments() {
        let cmd: Vec<std::ffi::OsString> = ["npm start", "--port", "8081", "NVM_INC=/x", "PATH=/y"]
            .map(Into::into)
            .into();
        assert_eq!(
            visible_args(&cmd).collect::<Vec<_>>(),
            ["npm start", "--port", "8081"]
        );
        let cmd: Vec<std::ffi::OsString> = ["env", "--opt=a"].map(Into::into).into();
        assert_eq!(visible_args(&cmd).count(), 2);
    }

    #[test]
    fn discovery_respects_depth_exclusions_and_repository_boundaries() -> io::Result<()> {
        let base = std::env::temp_dir()
            .canonicalize()?
            .join(format!("wttrim-discover-{}", std::process::id()));
        for dir in [
            "a/.git",
            "a/nested/.git",
            "group/b/.git",
            "group/deep/x/c/.git",
            "skip/d/.git",
            ".hidden/e/.git",
        ] {
            std::fs::create_dir_all(base.join(dir))?;
        }
        let found = discover_repositories(&[base.clone()], 2, &[base.join("skip")]);
        std::fs::remove_dir_all(&base)?;
        assert_eq!(found, [base.join("a"), base.join("group/b")]);
        Ok(())
    }

    #[test]
    fn watch_skips_unreadable_repositories_and_maps_worktrees_to_their_main() -> io::Result<()> {
        let base = std::env::temp_dir()
            .canonicalize()?
            .join(format!("wttrim-watch-{}", std::process::id()));
        let main = base.join("alpha");
        std::fs::create_dir_all(&main)?;
        let git = |args: &[&str]| {
            Command::new("git")
                .arg("-C")
                .arg(&main)
                .args(["-c", "user.name=F", "-c", "user.email=f@example.invalid"])
                .args(args)
                .status()
        };
        assert!(git(&["init", "-q"])?.success());
        assert!(git(&["commit", "-q", "--allow-empty", "-m", "base"])?.success());
        let linked = base.join("alpha-feature");
        assert!(
            git(&[
                "worktree",
                "add",
                "-q",
                "--detach",
                linked.to_str().unwrap()
            ])?
            .success()
        );
        let (mut sampler, errors) = Sampler::watch(&[main.clone(), base.join("missing")])?;
        let inv = sampler.sample();
        std::fs::remove_dir_all(&base)?;
        assert_eq!(errors.len(), 1);
        assert_eq!(inv.mains.get(&linked), Some(&main));
        assert_eq!(inv.mains.get(&main), Some(&main));
        assert!(Sampler::new(&[base.join("missing")]).is_err());
        Ok(())
    }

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
