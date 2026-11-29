#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod review;
mod settings;
mod settings_view;
mod theme;
mod view;

use gpui::{prelude::*, *};
use review::Review;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;
use wttrim_core::{
    Inventory, ProcessRow, Sampler,
    resources::{Change, Container, Docker, Removal, Snapshot},
};

actions!(worktree_trim, [Quit, OpenSettings]);

/// Samples of history kept per process and per worktree (2 s apart).
pub const HISTORY: usize = 40;
const SAMPLE_EVERY: Duration = Duration::from_secs(2);

pub type Id = (u32, u64);

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Monitor,
    Trim,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Sort {
    Stacks,
    Tree,
    Memory,
    Cpu,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ResView {
    Containers,
    Disk,
    Changes,
}

pub struct Track {
    pub cpu: VecDeque<f32>,
    pub mem0: u64,
}

pub enum Disk {
    Measuring,
    Ready {
        bytes: u64,
        blockers: Vec<String>,
        removable: bool,
        note: Option<String>,
    },
    Failed(String),
}

pub enum Changes {
    NoBaseline,
    Since { age_s: u64, rows: Vec<Change> },
    Failed(String),
}

pub struct Monitor {
    /// Session-only repository passed on the command line; overrides settings.
    pub override_repo: Option<PathBuf>,
    pub settings: settings::Settings,
    pub settings_draft: Option<settings_view::Draft>,
    /// Repositories being watched, after discovery.
    pub repos: Vec<PathBuf>,
    pub focus: FocusHandle,
    pub mode: Mode,
    pub sort: Sort,
    pub res_view: ResView,
    pub generation: u64,
    pub error: Option<String>,
    pub inv: Option<Arc<Inventory>>,
    pub selected: Option<PathBuf>,
    pub proc_sel: Option<Id>,
    pub show_quiet: bool,
    pub filter: String,
    pub filtering: bool,
    pub notice: Option<String>,
    pub marks: BTreeSet<Id>,
    pub tracks: HashMap<Id, Track>,
    pub wt_cpu: HashMap<PathBuf, VecDeque<f32>>,
    pub colors: HashMap<PathBuf, usize>,
    pub commands: HashMap<Id, String>,
    pub ports: HashMap<Id, BTreeSet<u16>>,
    pub commits: HashMap<PathBuf, String>,
    pub machine: (u64, u64),
    pub docker: Option<Result<Vec<Container>, String>>,
    pub docker_reading: bool,
    pub disk: HashMap<PathBuf, Disk>,
    pub changes: Option<Changes>,
    pub review: Option<Review>,
    pub status: Option<String>,
}

pub fn mib(bytes: u64) -> String {
    let m = bytes as f64 / 1_048_576.;
    if m >= 1024. {
        format!("{:.1} GB", m / 1024.)
    } else {
        format!("{m:.0} MB")
    }
}

pub fn ports_text(ports: &BTreeSet<u16>) -> String {
    ports
        .iter()
        .map(|p| format!(":{p}"))
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn age(start: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let s = now.saturating_sub(start);
    match s {
        _ if start == 0 => "?".into(),
        0..60 => format!("{s} s"),
        60..3600 => format!("{} min", s / 60),
        3600..86400 => format!("{} h", s / 3600),
        _ => format!("{} d", s / 86400),
    }
}

struct Sample {
    inv: Inventory,
    machine: (u64, u64),
    commands: HashMap<Id, String>,
    ports: Option<HashMap<Id, BTreeSet<u16>>>,
}

impl Monitor {
    fn new(
        override_repo: Option<PathBuf>,
        settings: settings::Settings,
        focus: FocusHandle,
    ) -> Self {
        Self {
            override_repo,
            settings,
            settings_draft: None,
            repos: Vec::new(),
            focus,
            mode: Mode::Monitor,
            sort: Sort::Stacks,
            res_view: ResView::Containers,
            generation: 0,
            error: None,
            inv: None,
            selected: None,
            proc_sel: None,
            show_quiet: false,
            filter: String::new(),
            filtering: false,
            notice: None,
            marks: BTreeSet::new(),
            tracks: HashMap::new(),
            wt_cpu: HashMap::new(),
            colors: HashMap::new(),
            commands: HashMap::new(),
            ports: HashMap::new(),
            commits: HashMap::new(),
            machine: (0, 0),
            docker: None,
            docker_reading: false,
            disk: HashMap::new(),
            changes: None,
            review: None,
            status: None,
        }
    }

    /// The repository's main worktree for `root` (itself for a main checkout).
    pub fn main_of(&self, root: &Path) -> PathBuf {
        self.inv
            .as_ref()
            .and_then(|i| i.mains.get(root))
            .cloned()
            .unwrap_or_else(|| root.to_path_buf())
    }

    pub fn repo_count(&self) -> usize {
        self.inv
            .as_ref()
            .map_or(0, |i| i.mains.values().collect::<BTreeSet<_>>().len())
    }

    pub fn repo_name(&self, root: &Path) -> String {
        self.main_of(root)
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }

    pub fn short(&self, root: &Path) -> String {
        let main = self.main_of(root);
        if main == root {
            return if self.repo_count() > 1 {
                self.repo_name(root)
            } else {
                "main checkout".into()
            };
        }
        let name = root
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        if let Some(main) = main.file_name() {
            let prefix = format!("{}-", main.to_string_lossy());
            if let Some(rest) = name.strip_prefix(&prefix) {
                return rest.to_owned();
            }
        }
        name
    }

    pub fn containers_for(&self, root: &Path) -> Vec<&Container> {
        let mut rows: Vec<_> = match &self.docker {
            Some(Ok(all)) => all
                .iter()
                .filter(|c| c.root.as_deref() == Some(root))
                .collect(),
            _ => Vec::new(),
        };
        rows.sort_by_key(|c| std::cmp::Reverse(c.memory));
        rows
    }

    pub fn rows(&self, root: &Path) -> &[ProcessRow] {
        self.inv
            .as_ref()
            .and_then(|inv| inv.groups.get(root))
            .map_or(&[], |v| v.as_slice())
    }

    pub fn find(&self, id: Id) -> Option<(&PathBuf, &ProcessRow)> {
        self.inv.as_ref()?.groups.iter().find_map(|(root, rows)| {
            rows.iter()
                .find(|p| (p.pid, p.start) == id)
                .map(|p| (root, p))
        })
    }

    /// Running = observed processes or attributed containers, directory present.
    pub fn is_running(&self, root: &Path) -> bool {
        root.is_dir() && (!self.rows(root).is_empty() || !self.containers_for(root).is_empty())
    }

    pub fn is_removed(&self, root: &Path) -> bool {
        !root.is_dir() && !self.rows(root).is_empty()
    }

    pub fn start_sampling(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let override_repo = self.override_repo.clone();
        let settings = self.settings.clone();
        self.status = Some("Finding repositories…".into());
        cx.spawn(async move |this, cx| {
            let created = cx
                .background_spawn(async move {
                    let repos = match override_repo {
                        Some(r) => vec![r],
                        None => settings.repositories(),
                    };
                    if repos.is_empty() {
                        return Err(std::io::Error::other(
                            "No repositories to watch yet. Open Settings (⌘,) and add a repository or a folder that contains repositories.",
                        ));
                    }
                    let (sampler, errors) = Sampler::watch(&repos)?;
                    Ok((repos, sampler, errors))
                })
                .await;
            let mut sampler = match created {
                Ok((repos, s, errors)) => {
                    let _ = this.update(cx, |v, cx| {
                        if v.generation == generation {
                            v.repos = repos;
                            if !errors.is_empty() {
                                v.notice = Some(format!(
                                    "{} location(s) could not be read by Git and were skipped: {}",
                                    errors.len(),
                                    errors[0]
                                ));
                            }
                            cx.notify();
                        }
                    });
                    s
                }
                Err(e) => {
                    let _ = this.update(cx, |v, cx| {
                        if v.generation == generation {
                            v.error = Some(e.to_string());
                            v.status = None;
                            cx.notify();
                        }
                    });
                    return;
                }
            };
            let mut known = HashSet::<Id>::new();
            let mut tick = 0u64;
            loop {
                let ports_due = tick % 3 == 0;
                let (s, k, sample) = cx
                    .background_spawn(async move {
                        let inv = sampler.sample();
                        let machine = sampler.machine_memory();
                        let fresh: Vec<Id> = inv
                            .groups
                            .values()
                            .flatten()
                            .map(|p| (p.pid, p.start))
                            .filter(|id| !known.contains(id))
                            .collect();
                        let commands = wttrim_core::command_lines(&fresh).unwrap_or_default();
                        known.extend(fresh);
                        let ports = if ports_due {
                            wttrim_core::listening_ports().ok()
                        } else {
                            None
                        };
                        (
                            sampler,
                            known,
                            Sample {
                                inv,
                                machine,
                                commands,
                                ports,
                            },
                        )
                    })
                    .await;
                sampler = s;
                known = k;
                let alive = this.update(cx, |v, cx| {
                    if v.generation != generation {
                        return false;
                    }
                    let first = v.inv.is_none();
                    v.apply(sample);
                    if first {
                        v.load_commits(cx);
                    }
                    if tick % 5 == 0 {
                        v.refresh_docker(cx);
                    }
                    cx.notify();
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
                tick += 1;
                cx.background_executor().timer(SAMPLE_EVERY).await;
            }
        })
        .detach();
        cx.notify();
    }

    fn apply(&mut self, sample: Sample) {
        let inv = sample.inv;
        let present: HashSet<Id> = inv
            .groups
            .values()
            .flatten()
            .map(|p| (p.pid, p.start))
            .collect();
        self.tracks.retain(|id, _| present.contains(id));
        for p in inv.groups.values().flatten() {
            let t = self.tracks.entry((p.pid, p.start)).or_insert(Track {
                cpu: VecDeque::new(),
                mem0: p.memory_bytes,
            });
            t.cpu.push_back(p.cpu.unwrap_or(0.));
            if t.cpu.len() > HISTORY {
                t.cpu.pop_front();
            }
        }
        for (root, rows) in &inv.groups {
            let h = self.wt_cpu.entry(root.clone()).or_default();
            // `+ 0.0` turns the empty sum (-0.0) into 0.0 so it never prints "-0.0%".
            h.push_back(rows.iter().filter_map(|p| p.cpu).sum::<f32>() + 0.0);
            if h.len() > HISTORY {
                h.pop_front();
            }
        }
        self.commands.extend(sample.commands);
        self.commands.retain(|id, _| present.contains(id));
        if let Some(p) = sample.ports {
            self.ports = p;
        }
        self.machine = sample.machine;
        self.marks.retain(|id| present.contains(id));
        self.inv = Some(Arc::new(inv));
        self.error = None;
        self.status = None;
        self.assign_colors();
        let roots: Vec<PathBuf> = self.inv.as_ref().unwrap().groups.keys().cloned().collect();
        if !self.selected.as_ref().is_some_and(|s| roots.contains(s)) {
            self.selected = roots
                .iter()
                .find(|r| self.is_running(r))
                .or_else(|| {
                    roots
                        .iter()
                        .filter(|r| self.repos.iter().any(|repo| repo.starts_with(r)))
                        .max_by_key(|r| r.components().count())
                })
                .or(roots.first())
                .cloned();
            self.proc_sel = None;
        }
        if !self.proc_sel.is_some_and(|id| present.contains(&id)) {
            self.proc_sel = self
                .selected
                .clone()
                .and_then(|r| view::ordered(self, &r).first().map(|row| row.id));
        }
    }

    fn assign_colors(&mut self) {
        let Some(inv) = self.inv.clone() else { return };
        for root in inv.groups.keys() {
            if !self.colors.contains_key(root) && (self.is_running(root) || self.is_removed(root)) {
                let next = self.colors.len();
                self.colors.insert(root.clone(), next);
            }
        }
    }

    fn load_commits(&mut self, cx: &mut Context<Self>) {
        let Some(inv) = self.inv.clone() else { return };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let commits = cx
                .background_spawn(async move {
                    inv.groups
                        .keys()
                        .filter(|r| r.is_dir())
                        .filter_map(|r| {
                            let out = std::process::Command::new("git")
                                .arg("-C")
                                .arg(r)
                                .args(["log", "-1", "--format=%cr"])
                                .output()
                                .ok()?;
                            out.status.success().then(|| {
                                (
                                    r.clone(),
                                    String::from_utf8_lossy(&out.stdout).trim().to_owned(),
                                )
                            })
                        })
                        .collect::<HashMap<_, _>>()
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if v.generation == generation {
                    v.commits = commits;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn refresh_docker(&mut self, cx: &mut Context<Self>) {
        let Some(inv) = self.inv.clone() else { return };
        if !self.settings.docker {
            self.docker = Some(Err("Docker reading is turned off in Settings.".into()));
            return;
        }
        if self.docker_reading {
            return;
        }
        self.docker_reading = true;
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    Docker::local()
                        .and_then(|d| d.running(&inv, true))
                        .map_err(|e| e.to_string())
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                v.docker_reading = false;
                if v.generation == generation {
                    v.docker = Some(result);
                    v.assign_colors();
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn measure_disk(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        if matches!(self.disk.get(&root), Some(Disk::Measuring)) {
            return;
        }
        self.disk.insert(root.clone(), Disk::Measuring);
        let repo = self.main_of(&root);
        cx.spawn(async move |this, cx| {
            let key = root.clone();
            let result = cx
                .background_spawn(async move {
                    let inv = wttrim_core::snapshot(std::slice::from_ref(&repo))?;
                    let containers = Docker::local().and_then(|d| d.running(&inv, false));
                    match containers {
                        Ok(containers) => match Removal::preview(&repo, &root, &inv, &containers) {
                            Ok(plan) => Ok(Disk::Ready {
                                bytes: plan.bytes,
                                removable: plan.blockers.is_empty(),
                                blockers: plan.blockers,
                                note: None,
                            }),
                            Err(e) => Ok(Disk::Ready {
                                bytes: wttrim_core::resources::checkout_bytes(&root)?,
                                blockers: Vec::new(),
                                removable: false,
                                note: Some(format!("Removal not offered: {e}.")),
                            }),
                        },
                        Err(e) => Ok(Disk::Ready {
                            bytes: wttrim_core::resources::checkout_bytes(&root)?,
                            blockers: Vec::new(),
                            removable: false,
                            note: Some(format!(
                                "Removal needs Docker evidence that no container uses this checkout: {e}"
                            )),
                        }),
                    }
                })
                .await
                .unwrap_or_else(|e: std::io::Error| Disk::Failed(e.to_string()));
            let _ = this.update(cx, |v, cx| {
                v.disk.insert(key, result);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn compare(&mut self, save: bool) {
        let (Some(inv), Some(Ok(containers))) = (&self.inv, &self.docker) else {
            self.changes = Some(Changes::Failed(
                "Waiting for a complete process and Docker reading.".into(),
            ));
            return;
        };
        let Some(main) = self.selected.as_ref().map(|r| self.main_of(r)) else {
            return;
        };
        let mut now = Snapshot::capture(inv, containers);
        // One baseline per repository, stored in that repository's Git directory.
        now.checkouts
            .retain(|root, _| inv.mains.get(root).is_none_or(|m| *m == main));
        let result = (|| -> std::io::Result<Changes> {
            let path = Snapshot::location(&main)?;
            if save {
                now.save(&path)?;
            }
            let Some(old) = Snapshot::load(&path)? else {
                return Ok(Changes::NoBaseline);
            };
            let age_s = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .saturating_sub(old.timestamp);
            Ok(Changes::Since {
                age_s,
                rows: now.changes(&old),
            })
        })();
        self.changes = Some(result.unwrap_or_else(|e| Changes::Failed(e.to_string())));
    }

    pub fn select_worktree(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.proc_sel = view::ordered(self, &root).first().map(|r| r.id);
        self.selected = Some(root.clone());
        if self.res_view == ResView::Disk {
            self.measure_disk(root, cx);
        }
        cx.notify();
    }

    pub fn toggle_mark(&mut self, id: Id) {
        if self.mode != Mode::Trim {
            return;
        }
        if let Some((_, p)) = self.find(id)
            && view::markable(p).is_ok()
            && !self.marks.remove(&id)
        {
            self.marks.insert(id);
        }
    }

    /// Restart discovery and sampling after the watched set changed.
    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let generation = self.generation;
        let (focus, settings, override_repo) = (
            self.focus.clone(),
            self.settings.clone(),
            self.override_repo.clone(),
        );
        let mode = self.mode;
        *self = Monitor::new(override_repo, settings, focus);
        self.generation = generation;
        self.mode = mode;
        self.start_sampling(cx);
    }

    pub fn find_port(&mut self, port: u16, cx: &mut Context<Self>) {
        let hit = self
            .ports
            .iter()
            .find(|(_, set)| set.contains(&port))
            .and_then(|(id, _)| self.find(*id).map(|(root, _)| (root.clone(), *id)));
        match hit {
            Some((root, id)) => {
                self.selected = Some(root);
                self.proc_sel = Some(id);
                self.notice = None;
                self.filter.clear();
                self.filtering = false;
            }
            None => {
                self.notice = Some(format!(
                    "No visible listener on :{port} belongs to these worktrees. Ports refresh every 6 s."
                ))
            }
        }
        cx.notify();
    }
}

fn main() {
    // A path argument watches just that repository for this session.
    let override_repo = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .map(|p| p.canonicalize().unwrap_or(p));
    let (mut settings, settings_error) = settings::Settings::load();
    // First launch from a terminal inside a repository: start by watching it.
    if override_repo.is_none()
        && settings.locations.is_empty()
        && let Ok(dir) = std::env::current_dir()
        && dir.ancestors().any(|d| d.join(".git").exists())
    {
        settings.locations.push(dir);
    }
    Application::new().run(move |cx| {
        cx.bind_keys([
            KeyBinding::new("cmd-w", Quit, None),
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-,", OpenSettings, None),
            KeyBinding::new("ctrl-,", OpenSettings, None),
        ]);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit()
            }
        })
        .detach();
        // Fit the visible screen: GPUI reports full display bounds, so leave
        // room for the menu bar and Dock (or taskbar).
        let screen = cx.primary_display().map(|d| d.bounds().size);
        let fit = |want: f32, have: Option<Pixels>, margin: f32, min: f32| {
            have.map_or(want, |h| (f32::from(h) - margin).clamp(min, want))
        };
        let bounds = Bounds::centered(
            None,
            size(
                px(fit(1360., screen.map(|s| s.width), 80., 1080.)),
                px(fit(900., screen.map(|s| s.height), 210., 600.)),
            ),
            cx,
        );
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(1080.), px(600.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("worktreeTrim".into()),
                    ..Default::default()
                }),
                ..Default::default()
            },
            move |window, cx| {
                window.on_window_should_close(cx, |_, cx| {
                    cx.quit();
                    true
                });
                cx.new(|cx| {
                    let focus = cx.focus_handle();
                    window.focus(&focus);
                    cx.observe_window_appearance(window, |_, _, cx| cx.notify())
                        .detach();
                    let mut view = Monitor::new(override_repo, settings, focus);
                    view.notice = settings_error;
                    view.start_sampling(cx);
                    view
                })
            },
        )
        .expect("open worktreeTrim window");
        cx.activate(true);
    });
}
