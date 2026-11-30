mod view;

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use wttrim_core::resources::{Container, Docker, Snapshot};
use wttrim_core::stop::{self, StopPlan, Target};
use wttrim_core::{Inventory, ProcessRow, Sampler};

type Identity = (u32, u64);
type Ports = HashMap<Identity, BTreeSet<u16>>;
type PortsReply = mpsc::Receiver<io::Result<(Ports, Option<u16>)>>;
type DockerReply = mpsc::Receiver<io::Result<Vec<Container>>>;
type ChangesReply = mpsc::Receiver<io::Result<Vec<String>>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Worktrees,
    Workloads,
    Inspector,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Processes,
    Containers,
    Changes,
}

struct App {
    inventory: Arc<Inventory>,
    root: Option<PathBuf>,
    process: Option<Identity>,
    pane: Pane,
    tab: Tab,
    trim: bool,
    marked: Vec<Target>,
    quiet: bool,
    filter: String,
    search: Option<String>,
    notice: String,
    history: VecDeque<u64>,
    command: Option<(Identity, String)>,
    ports: Ports,
    ports_known: bool,
    port_job: Option<PortsReply>,
    docker: Option<io::Result<Vec<Container>>>,
    docker_job: Option<DockerReply>,
    changes: Option<(PathBuf, Vec<String>)>,
    changes_job: Option<(PathBuf, ChangesReply)>,
    scroll: view::Scroll,
}

fn identity(p: &ProcessRow) -> Identity {
    (p.pid, p.start)
}

fn name(path: &Path) -> String {
    clean(
        &path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy(),
    )
}

fn clean(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() {
            out.extend(c.escape_default());
        } else {
            out.push(c);
        }
    }
    out
}

fn rss(rows: &[ProcessRow]) -> u64 {
    rows.iter().map(|p| p.memory_bytes).sum()
}

fn cpu(rows: &[ProcessRow]) -> f32 {
    rows.iter().filter_map(|p| p.cpu).sum::<f32>() + 0.0
}

fn process_order(rows: &[ProcessRow]) -> Vec<(&ProcessRow, usize)> {
    let pids: HashSet<_> = rows.iter().map(|p| p.pid).collect();
    let mut children = HashMap::<_, Vec<_>>::new();
    for p in rows {
        children
            .entry(p.parent.filter(|id| pids.contains(id)))
            .or_default()
            .push(p);
    }
    let mut stack: Vec<_> = children
        .remove(&None)
        .into_iter()
        .flatten()
        .rev()
        .map(|p| (p, 0))
        .collect();
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(rows.len());
    for fallback in rows {
        while let Some((p, depth)) = stack.pop() {
            if seen.insert(p.pid) {
                out.push((p, depth));
                if let Some(kids) = children.remove(&Some(p.pid)) {
                    stack.extend(kids.into_iter().rev().map(|p| (p, depth + 1)));
                }
            }
        }
        // Concurrent exit or PID reuse can leave a cycle in the sampled links.
        if seen.insert(fallback.pid) {
            out.push((fallback, 0));
        }
    }
    out
}

impl App {
    fn new(inventory: Inventory) -> Self {
        let mut app = Self {
            inventory: Arc::new(inventory),
            root: None,
            process: None,
            pane: Pane::Worktrees,
            tab: Tab::Processes,
            trim: false,
            marked: Vec::new(),
            quiet: false,
            filter: String::new(),
            search: None,
            notice: String::new(),
            history: VecDeque::new(),
            command: None,
            ports: Ports::new(),
            ports_known: false,
            port_job: None,
            docker: None,
            docker_job: None,
            changes: None,
            changes_job: None,
            scroll: view::Scroll::default(),
        };
        app.reconcile();
        app
    }

    fn processes(&self) -> &[ProcessRow] {
        self.root
            .as_ref()
            .and_then(|root| self.inventory.groups.get(root))
            .map_or(&[], Vec::as_slice)
    }

    fn process(&self) -> Option<&ProcessRow> {
        self.processes()
            .iter()
            .find(|p| Some(identity(p)) == self.process)
    }

    fn active(&self, root: &Path) -> bool {
        !self.inventory.groups[root].is_empty()
            || self
                .containers()
                .iter()
                .any(|c| c.root.as_deref() == Some(root))
    }

    fn containers(&self) -> &[Container] {
        self.docker
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .map_or(&[], Vec::as_slice)
    }

    fn roots(&self) -> Vec<&PathBuf> {
        let filter = self.filter.to_lowercase();
        let mut roots: Vec<_> = self
            .inventory
            .groups
            .keys()
            .filter(|root| {
                (self.quiet || !filter.is_empty() || self.active(root))
                    && (filter.is_empty()
                        || root.to_string_lossy().to_lowercase().contains(&filter)
                        || self
                            .inventory
                            .branches
                            .get(*root)
                            .is_some_and(|b| b.to_lowercase().contains(&filter)))
            })
            .collect();
        roots.sort_by_key(|r| {
            (
                !self.active(r),
                self.inventory.mains.get(*r).unwrap_or(r),
                *r,
            )
        });
        roots
    }

    fn repo(&self) -> Option<&PathBuf> {
        self.root
            .as_ref()
            .map(|root| self.inventory.mains.get(root).unwrap_or(root))
    }

    fn select_root(&mut self, root: Option<PathBuf>) {
        if self.root != root {
            self.root = root;
            self.process = None;
            self.scroll.reset_workload();
        }
        if self.process().is_none() {
            self.process = process_order(self.processes())
                .first()
                .map(|(p, _)| identity(p));
        }
    }

    fn reconcile(&mut self) {
        let roots = self.roots();
        let root = self
            .root
            .as_ref()
            .filter(|r| roots.contains(r))
            .cloned()
            .or_else(|| roots.first().map(|r| (*r).clone()));
        self.select_root(root);
        self.marked.retain(|t| {
            self.inventory.groups.get(&t.root).is_some_and(|ps| {
                ps.iter().any(|p| {
                    identity(p) == (t.pid, t.start)
                        && p.cwd == t.cwd
                        && p.name == t.name
                        && !p.last_observed
                })
            })
        });
    }

    fn move_selection(&mut self, delta: isize) {
        match self.pane {
            Pane::Worktrees => {
                let roots = self.roots();
                let next = next_index(
                    roots.iter().position(|r| Some(*r) == self.root.as_ref()),
                    roots.len(),
                    delta,
                );
                self.select_root(roots.get(next).map(|r| (*r).clone()));
            }
            Pane::Workloads if self.tab == Tab::Processes => {
                let rows = process_order(self.processes());
                let next = next_index(
                    rows.iter()
                        .position(|(p, _)| Some(identity(p)) == self.process),
                    rows.len(),
                    delta,
                );
                self.process = rows.get(next).map(|(p, _)| identity(p));
                self.scroll.inspector = 0;
            }
            Pane::Workloads => self.scroll.resource = scroll_by(self.scroll.resource, delta),
            Pane::Inspector => self.scroll.inspector = scroll_by(self.scroll.inspector, delta),
        }
    }

    fn set_tab(&mut self, tab: Tab) {
        self.tab = tab;
        self.pane = Pane::Workloads;
        self.scroll.resource = 0;
        self.notice.clear();
        match tab {
            Tab::Processes => {}
            Tab::Containers => self.read_docker(),
            Tab::Changes => self.read_changes(),
        }
    }

    fn read_docker(&mut self) {
        if self.docker_job.is_none() {
            let inventory = self.inventory.clone();
            self.docker_job = Some(job(move || Docker::local()?.running(&inventory, true)));
        }
    }

    fn read_changes(&mut self) {
        let Some(repo) = self.repo().cloned() else {
            return;
        };
        if self.changes_job.is_some() {
            return;
        }
        let inventory = self.inventory.clone();
        let baseline_repo = repo.clone();
        self.changes_job = Some((
            repo,
            job(move || {
                let path = Snapshot::location(&baseline_repo)?;
                let Some(old) = Snapshot::load(&path)? else {
                    return Ok(vec![
                        "No saved baseline. Run wttrim changes --save for this repository.".into(),
                    ]);
                };
                let containers = Docker::local()?.running(&inventory, true)?;
                let mut current = Snapshot::capture(&inventory, &containers);
                current
                    .checkouts
                    .retain(|root, _| inventory.mains.get(root).unwrap_or(root) == &baseline_repo);
                let mut lines = vec![format!("Saved baseline · Unix time {}", old.timestamp)];
                lines.extend(
                    current
                        .changes(&old)
                        .into_iter()
                        .map(|change| format!("{} · {}", name(&change.root), change.summary)),
                );
                if lines.len() == 1 {
                    lines.push("No changes observed.".into());
                }
                Ok(lines)
            }),
        ));
    }

    fn read_ports(&mut self, port: Option<u16>) {
        if self.port_job.is_none() {
            self.notice = "Looking up visible TCP listeners…".into();
            self.port_job = Some(job(move || Ok((wttrim_core::listening_ports()?, port))));
        } else {
            self.notice = "A port lookup is already running.".into();
        }
    }

    fn receive(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = receive(&mut self.docker_job) {
            self.docker = Some(result);
            self.reconcile();
            changed = true;
        }
        if let Some(result) = receive(&mut self.port_job) {
            self.notice.clear();
            match result {
                Ok((ports, query)) => {
                    self.ports = ports;
                    self.ports_known = true;
                    if let Some(port) = query {
                        let hit = self.inventory.groups.iter().find_map(|(root, rows)| {
                            rows.iter()
                                .find(|p| {
                                    self.ports
                                        .get(&identity(p))
                                        .is_some_and(|ps| ps.contains(&port))
                                })
                                .map(|p| (root.clone(), identity(p)))
                        });
                        if let Some((root, id)) = hit {
                            self.filter.clear();
                            self.select_root(Some(root));
                            self.process = Some(id);
                            self.set_tab(Tab::Processes);
                            self.notice = format!("TCP :{port} · PID {}", id.0);
                        } else {
                            self.notice =
                                format!("No visible listener on :{port} matched a worktree.");
                        }
                    }
                }
                Err(e) => self.notice = format!("TCP lookup unavailable: {e}"),
            }
            changed = true;
        }
        if let Some((repo, rx)) = &self.changes_job
            && let Some(result) = reply(rx)
        {
            self.changes = Some((
                repo.clone(),
                result.unwrap_or_else(|e| vec![format!("Comparison unavailable: {e}")]),
            ));
            self.changes_job = None;
            changed = true;
        }
        changed
    }

    fn search_key(&mut self, key: KeyCode) {
        let Some(query) = &mut self.search else {
            return;
        };
        match key {
            KeyCode::Esc => self.search = None,
            KeyCode::Backspace => {
                query.pop();
            }
            KeyCode::Char(c) if !c.is_control() => query.push(c),
            KeyCode::Enter => {
                let query = self.search.take().unwrap_or_default();
                if let Some(port) = query.strip_prefix(':') {
                    match port.parse::<u16>() {
                        Ok(port) if port != 0 => self.read_ports(Some(port)),
                        _ => self.notice = "Enter a TCP port from :1 to :65535.".into(),
                    }
                } else {
                    self.filter = query;
                    self.pane = Pane::Worktrees;
                    self.reconcile();
                }
            }
            _ => {}
        }
    }

    fn key(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        repos: &[PathBuf],
        key: KeyEvent,
    ) -> io::Result<bool> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Ok(false);
        }
        if self.search.is_some() {
            self.search_key(key.code);
            return Ok(true);
        }
        match key.code {
            KeyCode::Char('q') => return Ok(false),
            KeyCode::Esc if !self.filter.is_empty() => {
                self.filter.clear();
                self.reconcile();
            }
            KeyCode::Esc => return Ok(false),
            KeyCode::Char('/') => self.search = Some(self.filter.clone()),
            KeyCode::Char('1') => self.pane = Pane::Worktrees,
            KeyCode::Char('2') => self.pane = Pane::Workloads,
            KeyCode::Char('3') => self.pane = Pane::Inspector,
            KeyCode::Tab => {
                self.pane = match self.pane {
                    Pane::Worktrees => Pane::Workloads,
                    Pane::Workloads => Pane::Inspector,
                    Pane::Inspector => Pane::Worktrees,
                }
            }
            KeyCode::BackTab => {
                self.pane = match self.pane {
                    Pane::Worktrees => Pane::Inspector,
                    Pane::Workloads => Pane::Worktrees,
                    Pane::Inspector => Pane::Workloads,
                }
            }
            KeyCode::Up | KeyCode::Char('k') => self.move_selection(-1),
            KeyCode::Down | KeyCode::Char('j') => self.move_selection(1),
            KeyCode::PageUp => self.move_selection(-10),
            KeyCode::PageDown => self.move_selection(10),
            KeyCode::Char('a') => {
                self.quiet = !self.quiet;
                self.reconcile();
            }
            KeyCode::Char('w') => self.set_tab(Tab::Processes),
            KeyCode::Char('d') => self.set_tab(Tab::Containers),
            KeyCode::Char('c') => self.set_tab(Tab::Changes),
            KeyCode::Char('p') => self.read_ports(None),
            KeyCode::Enter if self.pane == Pane::Worktrees => {
                self.set_tab(self.tab);
                if self.tab == Tab::Processes
                    && self.processes().is_empty()
                    && self.root.as_ref().is_some_and(|root| self.active(root))
                {
                    self.set_tab(Tab::Containers);
                }
            }
            KeyCode::Enter if self.tab == Tab::Processes => {
                if let Some((pid, start)) = self.process {
                    let text = match wttrim_core::command_line(pid, start) {
                        Ok(Some(text)) => text,
                        Ok(None) => "Command unavailable".into(),
                        Err(e) => format!("Command unavailable: {e}"),
                    };
                    self.command = Some(((pid, start), text));
                    self.scroll.inspector = 0;
                    self.pane = Pane::Inspector;
                }
            }
            KeyCode::Char('t') => {
                self.trim = !self.trim;
                self.marked.clear();
                self.notice.clear();
            }
            KeyCode::Char(' ')
                if self.trim && self.tab == Tab::Processes && self.pane != Pane::Worktrees =>
            {
                if let (Some(root), Some(p)) = (&self.root, self.process()) {
                    if p.last_observed || stop::protection(&p.name).is_some() {
                        self.notice = "This process cannot be marked for stop.".into();
                    } else {
                        let target = Target::from_row(root.clone(), p);
                        if let Some(index) = self.marked.iter().position(|t| t == &target) {
                            self.marked.remove(index);
                        } else {
                            self.marked.push(target);
                        }
                        self.notice.clear();
                    }
                }
            }
            KeyCode::Char('s') if self.trim && !self.marked.is_empty() => {
                let plan = StopPlan::preview(&self.inventory, self.marked.clone());
                if self.review(
                    terminal,
                    "Review stop targets",
                    &plan.lines(),
                    plan.has_eligible_target(),
                )? {
                    let results = plan.execute(repos);
                    self.marked.clear();
                    self.review(terminal, "Stop results", &results, false)?;
                    self.notice = "Stop review completed. See results for each target.".into();
                } else {
                    self.notice = "Review closed. No stop sent.".into();
                }
            }
            KeyCode::Char('s') if !self.trim => {
                self.notice = "Monitor is read-only. Press t to enter Trim.".into();
            }
            _ => {}
        }
        Ok(true)
    }
}

fn next_index(at: Option<usize>, len: usize, delta: isize) -> usize {
    at.map_or(0, |i| i.saturating_add_signed(delta))
        .min(len.saturating_sub(1))
}

fn scroll_by(offset: u16, delta: isize) -> u16 {
    (offset as usize)
        .saturating_add_signed(delta)
        .min(u16::MAX as usize) as u16
}

fn job<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> mpsc::Receiver<io::Result<T>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(work());
    });
    rx
}

fn reply<T>(rx: &mpsc::Receiver<io::Result<T>>) -> Option<io::Result<T>> {
    match rx.try_recv() {
        Ok(result) => Some(result),
        Err(mpsc::TryRecvError::Empty) => None,
        Err(mpsc::TryRecvError::Disconnected) => {
            Some(Err(io::Error::other("lookup ended without a result")))
        }
    }
}

fn receive<T>(pending: &mut Option<mpsc::Receiver<io::Result<T>>>) -> Option<io::Result<T>> {
    let result = reply(pending.as_ref()?)?;
    *pending = None;
    Some(result)
}

pub fn run(repos: Vec<PathBuf>) -> io::Result<()> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err(io::Error::other(
            "interactive terminal required; use wttrim list for a snapshot",
        ));
    }
    let mut sampler = Sampler::new(&repos)?;
    let mut app = App::new(sampler.sample());
    let (tx, rx) = mpsc::sync_channel(1);
    let (stop, stopped) = mpsc::channel::<()>();
    std::thread::spawn(move || {
        while matches!(
            stopped.recv_timeout(Duration::from_secs(2)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ) {
            if tx.send(sampler.sample()).is_err() {
                break;
            }
        }
    });
    let mut terminal = ratatui::try_init()?;
    let result = (|| {
        let mut redraw = true;
        loop {
            if let Ok(next) = rx.try_recv() {
                if app.history.len() == 40 {
                    app.history.pop_front();
                }
                app.history
                    .push_back((next.groups.values().map(|ps| cpu(ps)).sum::<f32>() * 10.0) as u64);
                app.inventory = Arc::new(next);
                app.reconcile();
                redraw = true;
            }
            if app.tab == Tab::Changes
                && let Some(repo) = app.repo()
                && !app
                    .changes
                    .as_ref()
                    .is_some_and(|(cached, _)| cached == repo)
                && app.changes_job.is_none()
            {
                app.read_changes();
            }
            redraw |= app.receive();
            if redraw {
                terminal.draw(|frame| app.render(frame))?;
                redraw = false;
            }
            if event::poll(Duration::from_millis(150))? {
                match event::read()? {
                    Event::Resize(..) => redraw = true,
                    Event::Key(key) if key.kind == KeyEventKind::Press => {
                        if !app.key(&mut terminal, &repos, key)? {
                            break;
                        }
                        redraw = true;
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    })();
    drop(stop);
    result.and(ratatui::try_restore())
}
