use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::Inventory;

fn output(cmd: &mut Command) -> io::Result<Vec<u8>> {
    let result = cmd.output()?;
    if !result.status.success() {
        return Err(io::Error::other(
            String::from_utf8_lossy(&result.stderr).trim().to_owned(),
        ));
    }
    Ok(result.stdout)
}

fn text(cmd: &mut Command) -> io::Result<String> {
    String::from_utf8(output(cmd)?).map_err(io::Error::other)
}

fn git(dir: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(dir);
    cmd
}

#[derive(Deserialize)]
struct Metadata {
    id: String,
    name: String,
    directory: Option<String>,
    service: Option<String>,
    binds: Vec<String>,
}

#[derive(Clone)]
pub struct Container {
    pub id: String,
    pub name: String,
    pub service: Option<String>,
    pub root: Option<PathBuf>,
    pub memory: Option<u64>,
    binds: Vec<PathBuf>,
}

pub struct Docker {
    host: String,
}

fn docker_command() -> Command {
    // Finder starts apps with a shorter PATH than an interactive terminal.
    #[cfg(target_os = "macos")]
    if !std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .any(|dir| dir.join("docker").is_file())
    {
        for path in [
            "/Applications/Docker.app/Contents/Resources/bin/docker",
            "/opt/homebrew/bin/docker",
            "/usr/local/bin/docker",
        ] {
            if Path::new(path).is_file() {
                return Command::new(path);
            }
        }
    }
    Command::new("docker")
}

fn within(path: &Path, root: &Path) -> bool {
    // Only stat ancestors whose final name matches: symlinked spellings of the
    // same directory share it, and unrelated paths (possibly in protected
    // folders) are never touched.
    path.is_absolute()
        && path.ancestors().any(|p| {
            p == root
                || (p.file_name().is_some()
                    && p.file_name() == root.file_name()
                    && same_file::is_same_file(p, root).unwrap_or(false))
        })
}

impl Docker {
    pub fn local() -> io::Result<Self> {
        let host = match (
            std::env::var("DOCKER_CONTEXT"),
            std::env::var("DOCKER_HOST"),
        ) {
            (Err(_), Ok(host)) if !host.is_empty() => host,
            _ => text(docker_command().args([
                "context",
                "inspect",
                "--format",
                "{{.Endpoints.docker.Host}}",
            ]))?
            .trim()
            .into(),
        };
        if !(host.starts_with("unix:///") || host.starts_with("npipe:////./pipe/")) {
            return Err(io::Error::other(
                "remote Docker contexts cannot establish local checkout ownership",
            ));
        }
        Ok(Self { host })
    }

    fn cli(&self) -> Command {
        let mut cmd = docker_command();
        cmd.env_remove("DOCKER_CONTEXT")
            .arg("--host")
            .arg(&self.host);
        cmd
    }

    pub fn running(&self, inventory: &Inventory, stats: bool) -> io::Result<Vec<Container>> {
        let ids = text(self.cli().args(["ps", "--no-trunc", "--quiet"]))?;
        if ids.trim().is_empty() {
            return Ok(Vec::new());
        }
        // Request only attribution fields, never environment or credentials.
        let format = r#"{"id":{{json .Id}},"name":{{json .Name}},"directory":{{json (index .Config.Labels "com.docker.compose.project.working_dir")}},"service":{{json (index .Config.Labels "com.docker.compose.service")}},"binds":[{{range .Mounts}}{{if eq .Type "bind"}}{{json .Source}},{{end}}{{end}}""]}"#;
        let meta = text(
            self.cli()
                .args(["inspect", "--type", "container", "--format", format])
                .args(ids.split_whitespace()),
        )?;
        let mut rows = Vec::new();
        for line in meta.lines() {
            let m: Metadata = serde_json::from_str(line)?;
            let root = m
                .directory
                .as_deref()
                .map(Path::new)
                .filter(|p| p.is_absolute())
                .and_then(|dir| {
                    inventory
                        .groups
                        .keys()
                        .filter(|root| root.is_dir() && within(dir, root))
                        .max_by_key(|p| p.components().count())
                })
                .cloned();
            rows.push(Container {
                id: m.id,
                name: m.name.trim_start_matches('/').into(),
                root,
                service: m.service.filter(|s| !s.is_empty()),
                memory: None,
                binds: m
                    .binds
                    .into_iter()
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from)
                    .collect(),
            });
        }
        let owned: Vec<_> = rows
            .iter()
            .filter(|c| c.root.is_some())
            .map(|c| c.id.as_str())
            .collect();
        if stats && !owned.is_empty() {
            let values = text(
                self.cli()
                    .args([
                        "stats",
                        "--no-stream",
                        "--no-trunc",
                        "--format",
                        "{{.ID}}\t{{.MemUsage}}",
                    ])
                    .args(owned),
            )?;
            for line in values.lines() {
                if let Some((id, usage)) = line.split_once('\t')
                    && let Some(row) = rows.iter_mut().find(|c| c.id == id)
                {
                    row.memory = usage.split('/').next().and_then(parse_bytes);
                }
            }
        }
        Ok(rows)
    }

    pub fn stop(&self, target: &Container, inventory: &Inventory) -> io::Result<()> {
        if target.root.is_none()
            || !self
                .running(inventory, false)?
                .iter()
                .any(|c| c.id == target.id && c.root == target.root)
        {
            return Err(io::Error::other("container exited or attribution changed"));
        }
        output(self.cli().args(["stop", "--time", "10", &target.id]))?;
        Ok(())
    }
}

fn parse_bytes(s: &str) -> Option<u64> {
    let s = s.trim();
    let i = s.find(|c: char| c.is_ascii_alphabetic())?;
    let value: f64 = s[..i].trim().parse().ok()?;
    let scale = match &s[i..] {
        "B" => 1,
        "KiB" => 1024,
        "MiB" => 1024u64.pow(2),
        "GiB" => 1024u64.pow(3),
        "TiB" => 1024u64.pow(4),
        _ => return None,
    };
    Some((value * scale as f64).round() as u64)
}

#[derive(Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub name: String,
    pub bytes: Option<u64>,
}

pub struct Change {
    pub root: PathBuf,
    /// `None` for checkout-level changes.
    pub id: Option<String>,
    pub summary: String,
}

#[derive(Serialize, Deserialize)]
pub struct Snapshot {
    pub timestamp: u64,
    pub checkouts: BTreeMap<PathBuf, BTreeMap<String, Item>>,
}

impl Snapshot {
    /// Structured comparison against an older snapshot.
    pub fn changes(&self, old: &Self) -> Vec<Change> {
        use std::collections::BTreeSet;
        let mib = |n: u64| format!("{:.1} MiB", n as f64 / 1048576.0);
        let mut out = Vec::new();
        for root in old
            .checkouts
            .keys()
            .chain(self.checkouts.keys())
            .collect::<BTreeSet<_>>()
        {
            let empty = Default::default();
            if !old.checkouts.contains_key(root) || !self.checkouts.contains_key(root) {
                out.push(Change {
                    root: root.clone(),
                    id: None,
                    summary: if self.checkouts.contains_key(root) {
                        "checkout newly observed".into()
                    } else {
                        "checkout no longer listed".into()
                    },
                });
            }
            let before = old.checkouts.get(root).unwrap_or(&empty);
            let after = self.checkouts.get(root).unwrap_or(&empty);
            for id in before.keys().chain(after.keys()).collect::<BTreeSet<_>>() {
                let summary = match (before.get(id), after.get(id)) {
                    (None, Some(a)) => format!(
                        "new {:?}, {}",
                        a.name,
                        a.bytes.map_or_else(|| "memory unavailable".into(), mib)
                    ),
                    (Some(a), None) => format!("no longer observed {:?}", a.name),
                    (Some(a), Some(b)) if a.bytes != b.bytes => format!(
                        "{:?}: {} → {}",
                        b.name,
                        a.bytes.map_or_else(|| "unknown".into(), mib),
                        b.bytes.map_or_else(|| "unknown".into(), mib)
                    ),
                    _ => continue,
                };
                out.push(Change {
                    root: root.clone(),
                    id: Some(id.clone()),
                    summary,
                });
            }
        }
        out
    }

    pub fn differences(&self, old: &Self) -> Vec<String> {
        self.changes(old)
            .into_iter()
            .map(|c| match c.id {
                None => format!("{:?}  {}", c.root, c.summary),
                Some(id) => format!("{:?} {id}  {}", c.root, c.summary),
            })
            .collect()
    }

    pub fn capture(inventory: &Inventory, containers: &[Container]) -> Self {
        let mut checkouts = BTreeMap::new();
        for (root, rows) in &inventory.groups {
            let mut items = BTreeMap::new();
            for p in rows {
                items.insert(
                    format!("pid:{}:{}", p.pid, p.start),
                    Item {
                        name: p.name.clone(),
                        bytes: Some(p.memory_bytes),
                    },
                );
            }
            for c in containers.iter().filter(|c| c.root.as_ref() == Some(root)) {
                items.insert(
                    format!("docker:{}", c.id),
                    Item {
                        name: c.name.clone(),
                        bytes: c.memory,
                    },
                );
            }
            checkouts.insert(root.clone(), items);
        }
        Self {
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            checkouts,
        }
    }

    pub fn location(repo: &Path) -> io::Result<PathBuf> {
        let mut bytes =
            output(git(repo).args(["rev-parse", "--path-format=absolute", "--git-common-dir"]))?;
        if bytes.last() == Some(&b'\n') {
            bytes.pop();
        }
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
        Ok(crate::git_path(&bytes)?.join("wttrim-snapshot-v1.json"))
    }

    pub fn load(path: &Path) -> io::Result<Option<Self>> {
        match fs::File::open(path) {
            Ok(file) => Ok(Some(serde_json::from_reader(file)?)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, path: &Path) -> io::Result<()> {
        let mut tmp = tempfile::NamedTempFile::new_in(
            path.parent()
                .ok_or_else(|| io::Error::other("missing snapshot directory"))?,
        )?;
        serde_json::to_writer(tmp.as_file_mut(), self)?;
        tmp.flush()?;
        tmp.persist(path).map_err(|e| e.error)?;
        Ok(())
    }
}

/// Sum of regular file sizes beneath `root`, without following symlinks.
/// A logical size, not a prediction of freed disk blocks.
pub fn checkout_bytes(root: &Path) -> io::Result<u64> {
    let mut bytes = 0;
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in fs::read_dir(dir)? {
            let e = entry?;
            let kind = e.file_type()?;
            if kind.is_dir() {
                dirs.push(e.path());
            } else if kind.is_file() {
                bytes += e.metadata()?.len();
            }
        }
    }
    Ok(bytes)
}

pub struct Removal {
    root: PathBuf,
    head: String,
    branch: String,
    pub bytes: u64,
    pub blockers: Vec<String>,
}

impl Removal {
    pub fn preview(
        repo: &Path,
        root: &Path,
        inventory: &Inventory,
        containers: &[Container],
    ) -> io::Result<Self> {
        let root = root.canonicalize()?;
        let mut blockers = Vec::new();
        let list = output(git(repo).args(["worktree", "list", "--porcelain", "-z"]))?;
        let roots = crate::worktree_paths(&list)?;
        if !roots
            .iter()
            .any(|(p, _)| p.canonicalize().ok().as_ref() == Some(&root))
            || text(git(&root).args(["rev-parse", "--path-format=absolute", "--git-dir"]))?
                == text(git(&root).args([
                    "rev-parse",
                    "--path-format=absolute",
                    "--git-common-dir",
                ]))?
        {
            return Err(io::Error::other(
                "choose the exact path of a registered linked checkout (not the main checkout)",
            ));
        }
        if std::env::current_dir()?.canonicalize()?.starts_with(&root) {
            blockers.push("wttrim is running inside the target checkout".into());
        }
        if roots.iter().any(|(p, _)| {
            p.canonicalize()
                .is_ok_and(|other| other != root && within(&other, &root))
        }) {
            blockers.push("another registered checkout is nested inside the target".into());
        }
        if inventory.groups.iter().any(|(p, rows)| {
            !rows.is_empty() && p.canonicalize().is_ok_and(|p| p.starts_with(&root))
        }) {
            blockers.push("observed processes still use the checkout".into());
        }
        if containers.iter().any(|c| {
            c.root
                .as_ref()
                .is_some_and(|p| p.canonicalize().ok().as_ref() == Some(&root))
                || c.binds.iter().any(|p| within(p, &root) || within(&root, p))
        }) {
            blockers
                .push("running container uses this checkout or an overlapping bind mount".into());
        }
        if !output(git(&root).args([
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignore-submodules=none",
        ]))?
        .is_empty()
        {
            blockers.push("uncommitted or untracked files".into());
        }
        // Ignored files may be local secrets, databases, or irreplaceable outputs.
        let ignored = output(git(&root).args([
            "ls-files",
            "--others",
            "--ignored",
            "--exclude-standard",
            "--directory",
            "-z",
        ]))?;
        for field in ignored.split(|&b| b == 0).filter(|x| !x.is_empty()) {
            let p = crate::git_path(field)?;
            let generated = field.ends_with(b"/")
                && p.file_name().is_some_and(|s| {
                    [OsStr::new("node_modules"), OsStr::new("target")].contains(&s)
                });
            if !generated {
                blockers.push(format!("ignored local data: {p:?}"));
                break;
            }
        }
        let head = text(git(&root).args(["rev-parse", "HEAD"]))?
            .trim()
            .to_owned();
        let branch = text(git(&root).args(["branch", "--show-current"]))?
            .trim()
            .to_owned();
        let upstream = text(git(&root).args(["rev-parse", "--symbolic-full-name", "@{upstream}"]))
            .unwrap_or_default();
        if !upstream.trim().starts_with("refs/remotes/")
            || !git(&root)
                .args(["merge-base", "--is-ancestor", &head, upstream.trim()])
                .status()?
                .success()
        {
            blockers.push(
                "HEAD is not confirmed reachable from a configured remote-tracking upstream".into(),
            );
        }
        let bytes = checkout_bytes(&root)?;
        Ok(Self {
            root,
            head,
            branch,
            bytes,
            blockers,
        })
    }

    pub fn execute(self, repo: &Path) -> io::Result<()> {
        if !self.blockers.is_empty() {
            return Err(io::Error::other("blocked removal"));
        }
        let inventory = crate::snapshot(&[repo.into()])?;
        let containers = Docker::local()?.running(&inventory, false)?;
        let fresh = Self::preview(repo, &self.root, &inventory, &containers)?;
        if !fresh.blockers.is_empty()
            || self.head != fresh.head
            || self.branch != fresh.branch
            || self.bytes != fresh.bytes
        {
            return Err(io::Error::other("checkout changed; review again"));
        }
        output(git(repo).args(["worktree", "remove"]).arg(&self.root))?;
        Ok(())
    }
}
