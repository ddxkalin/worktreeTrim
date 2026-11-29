use std::collections::{HashMap, HashSet};
use std::io::{self, IsTerminal};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::prelude::*;
use ratatui::widgets::{Block, List, ListState, Paragraph, Wrap};
use wttrim_core::stop::{StopPlan, Target};
use wttrim_core::{Inventory, ProcessRow, Sampler};

#[derive(Clone, PartialEq, Eq)]
struct Key {
    root: PathBuf,
    process: Option<(u32, u64)>,
}

struct Row {
    key: Key,
    text: String,
}

fn process_rows(root: &Path, processes: &[ProcessRow], rows: &mut Vec<Row>) {
    let checkout = root
        .file_name()
        .unwrap_or(root.as_os_str())
        .to_string_lossy();
    let pids: HashSet<_> = processes.iter().map(|p| p.pid).collect();
    let mut children = HashMap::<Option<u32>, Vec<&ProcessRow>>::new();
    for p in processes {
        children
            .entry(p.parent.filter(|id| pids.contains(id)))
            .or_default()
            .push(p);
    }
    let mut stack: Vec<_> = children
        .remove(&None)
        .unwrap_or_default()
        .into_iter()
        .rev()
        .map(|p| (p, 0))
        .collect();
    let mut seen = HashSet::new();
    // A parent can disappear or a PID can be recycled between OS reads.
    // Include even rows that cannot be reached from a tree root.
    for fallback in processes {
        while let Some((p, depth)) = stack.pop() {
            if !seen.insert(p.pid) {
                continue;
            }
            let cpu = p.cpu.map_or_else(|| "—".into(), |v| format!("{v:.1}%"));
            let dir = p.cwd.strip_prefix(root).unwrap_or(&p.cwd);
            rows.push(Row {
                key: Key {
                    root: root.into(),
                    process: Some((p.pid, p.start)),
                },
                text: format!(
                    "  {checkout}  {:>7} {:>7} {:>6} MiB  {}{}  {}{}",
                    p.pid,
                    cpu,
                    p.memory_bytes / 1_048_576,
                    "  ".repeat(depth.min(12)),
                    p.name.escape_default(),
                    dir.display(),
                    if p.last_observed {
                        " (last observed)"
                    } else {
                        ""
                    }
                ),
            });
            if let Some(kids) = children.remove(&Some(p.pid)) {
                stack.extend(kids.into_iter().rev().map(|kid| (kid, depth + 1)));
            }
        }
        if !seen.contains(&fallback.pid) {
            // A cycle is ambiguous; show each remaining member once.
            rows.push(Row {
                key: Key {
                    root: root.into(),
                    process: Some((fallback.pid, fallback.start)),
                },
                text: format!(
                    "  {checkout}  {}  {}  (parent unclear)",
                    fallback.pid,
                    fallback.name.escape_default()
                ),
            });
            seen.insert(fallback.pid);
        }
    }
}

fn rows(inventory: &Inventory, show_all: bool, expanded: &HashSet<PathBuf>) -> Vec<Row> {
    let mut roots: Vec<_> = inventory
        .groups
        .iter()
        .filter(|(_, ps)| show_all || !ps.is_empty())
        .collect();
    roots.sort_by_key(|(_, ps)| ps.is_empty());
    let mut rows = Vec::new();
    for (root, ps) in roots {
        let open = expanded.contains(root);
        let count = if ps.is_empty() {
            "no observed processes".into()
        } else {
            format!("{} observed", ps.len())
        };
        rows.push(Row {
            key: Key {
                root: root.clone(),
                process: None,
            },
            text: format!(
                "{} {}   [{}]   ·   {count}",
                if open { "▾" } else { "▸" },
                root.file_name()
                    .unwrap_or(root.as_os_str())
                    .to_string_lossy(),
                inventory.branches[root]
            ),
        });
        if open {
            process_rows(root, ps, &mut rows);
        }
    }
    rows
}

pub fn run(repos: Vec<PathBuf>) -> io::Result<()> {
    if !io::stdout().is_terminal() || !io::stdin().is_terminal() {
        return Err(io::Error::other(
            "interactive terminal required; use wttrim list for a snapshot",
        ));
    }
    let mut sampler = Sampler::new(&repos)?;
    let mut inventory = sampler.sample();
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
    let result = interact(&mut terminal, &mut inventory, rx, &repos);
    drop(stop);
    let restored = ratatui::try_restore();
    result.and(restored)
}

fn interact(
    terminal: &mut ratatui::DefaultTerminal,
    inventory: &mut Inventory,
    rx: mpsc::Receiver<Inventory>,
    repos: &[PathBuf],
) -> io::Result<()> {
    let mut state = ListState::default();
    let mut expanded = HashSet::new();
    let mut show_all = false;
    let mut selected: Option<Key> = None;
    let mut command = None;
    let mut lookup = None::<(Key, mpsc::Receiver<io::Result<String>>)>;
    let mut redraw = true;
    let mut visible = rows(inventory, show_all, &expanded);
    let mut marked = Vec::<Target>::new();
    loop {
        if let Ok(next) = rx.try_recv() {
            *inventory = next;
            visible = rows(inventory, show_all, &expanded);
            redraw = true;
        }
        let index = selected
            .as_ref()
            .and_then(|key| visible.iter().position(|r| &r.key == key))
            .or_else(|| {
                selected
                    .as_ref()
                    .and_then(|key| visible.iter().position(|r| r.key.root == key.root))
            })
            .unwrap_or(0);
        let key = visible.get(index).map(|r| r.key.clone());
        if key != selected {
            command = None;
        }
        selected = key;
        if let Some((target, reply)) = &lookup {
            if Some(target) != selected.as_ref() {
                lookup = None;
            } else if let Ok(result) = reply.try_recv() {
                command = Some(result.unwrap_or_else(|e| format!("Lookup unavailable: {e}")));
                lookup = None;
                redraw = true;
            }
        }
        state.select(selected.as_ref().map(|_| index));
        if redraw {
            let detail = selected.as_ref().map_or_else(
                || "Press a to show all worktrees.".into(),
                |key| {
                    if let Some((pid, start)) = key.process
                        && let Some(p) = inventory.groups[&key.root]
                            .iter()
                            .find(|p| (p.pid, p.start) == (pid, start))
                    {
                        return format!(
                            "Worktree: {:?}\n{}: {:?}\n{}",
                            key.root,
                            if p.last_observed {
                                "Last observed CWD (checkout missing)"
                            } else {
                                "Matched CWD"
                            },
                            p.cwd,
                            command.as_deref().unwrap_or("Enter: inspect command")
                        );
                    }
                    format!(
                        "Worktree: {:?}\n{}",
                        key.root,
                        command.as_deref().unwrap_or("d: inspect Docker memory")
                    )
                },
            );
            terminal.draw(|f| {
                let [body, details, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(7), Constraint::Length(2)]).areas(f.area());
                let view = List::new(visible.iter().map(|r| {
                    if marked.iter().any(|t| r.key.process == Some((t.pid,t.start)) && r.key.root == t.root) {
                        format!("✓ {}", r.text)
                    } else { r.text.clone() }
                }))
                    .block(Block::bordered().title(" worktreeTrim  /  worktree · PID · CPU · RAM · process · directory "))
                    .highlight_symbol("› ").highlight_style(Style::default().fg(Color::Cyan).bold());
                f.render_stateful_widget(view, body, &mut state);
                let title = selected.as_ref().map_or("Evidence".into(), |key| format!(" Git: {} ",inventory.branches[&key.root]));
                f.render_widget(Paragraph::new(detail).wrap(Wrap { trim: false }).block(Block::bordered().title(title)), details);
                f.render_widget(Paragraph::new(format!("↑↓ move  Enter inspect  p ports  d Docker  a {}  Space mark  s stop ({})  q quit\nUnknown ownership · working directory unavailable: {} (machine-wide)",
                    if show_all { "hide empty" } else { "show all" }, marked.len(), inventory.unavailable_cwd)), footer);
            })?;
            redraw = false;
        }
        if !event::poll(Duration::from_millis(200))? {
            continue;
        }
        let key = match event::read()? {
            Event::Resize(..) => {
                redraw = true;
                continue;
            }
            Event::Key(k) if k.kind == KeyEventKind::Press => k,
            _ => continue,
        };
        match key.code {
            KeyCode::Char(' ') | KeyCode::Char('s') => {
                let current = selected.as_ref().and_then(|key| {
                    let id = key.process?;
                    let row = inventory
                        .groups
                        .get(&key.root)?
                        .iter()
                        .find(|r| (r.pid, r.start) == id)?;
                    Some(Target::from_row(key.root.clone(), row))
                });
                if key.code == KeyCode::Char(' ') {
                    if let Some(target) = current {
                        if let Some(i) = marked.iter().position(|t| t == &target) {
                            marked.remove(i);
                        } else {
                            marked.push(target);
                        }
                    }
                } else {
                    let targets = if marked.is_empty() {
                        current.into_iter().collect()
                    } else {
                        marked.clone()
                    };
                    if !targets.is_empty() {
                        let plan = StopPlan::preview(inventory, targets);
                        if stop_screen(terminal, "Review stop targets", &plan.lines(), true)? {
                            let results = plan.execute(repos);
                            marked.clear();
                            stop_screen(terminal, "Stop results", &results, false)?;
                        }
                    }
                }
            }
            KeyCode::Char('d') if lookup.is_none() => {
                if let Some(key) = &selected {
                    let root = key.root.clone();
                    let repos = repos.to_vec();
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let result = (|| {
                            let inventory = wttrim_core::snapshot(&repos)?;
                            let rows = wttrim_core::resources::Docker::local()?
                                .running(&inventory, true)?;
                            let services: Vec<_> = rows
                                .iter()
                                .filter(|c| c.root.as_ref() == Some(&root))
                                .map(|c| {
                                    format!(
                                        "{}: {}",
                                        c.name,
                                        c.memory.map_or_else(
                                            || "unavailable".into(),
                                            |n| format!("{:.1} MiB", n as f64 / 1048576.0)
                                        )
                                    )
                                })
                                .collect();
                            Ok(if services.is_empty() {
                                "No attributed running containers".into()
                            } else {
                                format!("Docker memory: {}", services.join(" · "))
                            })
                        })();
                        let _ = tx.send(result);
                    });
                    lookup = Some((key.clone(), rx));
                    command = Some("Reading Compose labels and Docker memory…".into());
                }
            }
            KeyCode::Char('p') if lookup.is_none() => {
                if let Some(key) = &selected
                    && let Some(identity) = key.process
                {
                    let (tx, rx) = mpsc::channel();
                    std::thread::spawn(move || {
                        let result = wttrim_core::listening_ports().map(|ports| {
                            ports.get(&identity).map_or_else(
                                || "No visible listening TCP ports".into(),
                                |set| {
                                    format!(
                                        "Listening TCP: {}",
                                        set.iter()
                                            .map(u16::to_string)
                                            .collect::<Vec<_>>()
                                            .join(", ")
                                    )
                                },
                            )
                        });
                        let _ = tx.send(result);
                    });
                    lookup = Some((key.clone(), rx));
                    command = Some("Looking up listening TCP ports…".into());
                }
            }
            KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(()),
            KeyCode::Up | KeyCode::Char('k') => {
                selected = visible.get(index.saturating_sub(1)).map(|r| r.key.clone());
                command = None;
            }
            KeyCode::Down | KeyCode::Char('j') => {
                selected = visible
                    .get((index + 1).min(visible.len().saturating_sub(1)))
                    .map(|r| r.key.clone());
                command = None;
            }
            KeyCode::Char('a') => {
                show_all = !show_all;
                visible = rows(inventory, show_all, &expanded);
            }
            KeyCode::Enter => {
                lookup = None;
                if let Some(key) = &selected {
                    if let Some((pid, start)) = key.process {
                        command = Some(
                            wttrim_core::command_line(pid, start)?
                                .unwrap_or_else(|| "Command unavailable".into()),
                        );
                    } else {
                        if !expanded.remove(&key.root) {
                            expanded.insert(key.root.clone());
                        }
                        visible = rows(inventory, show_all, &expanded);
                    }
                }
            }
            _ => continue,
        }
        redraw = true;
    }
}

fn stop_screen(
    terminal: &mut ratatui::DefaultTerminal,
    title: &str,
    lines: &[String],
    confirm: bool,
) -> io::Result<bool> {
    let mut scroll = 0u16;
    loop {
        terminal.draw(|frame| {
            let [body, footer] =
                Layout::vertical([Constraint::Min(1), Constraint::Length(2)]).areas(frame.area());
            frame.render_widget(
                Paragraph::new(lines.join("\n\n"))
                    .wrap(Wrap { trim: false })
                    .scroll((scroll, 0))
                    .block(Block::bordered().title(title)),
                body,
            );
            let help = if confirm {
                "y confirm eligible targets   Esc/n cancel   ↑↓ scroll"
            } else {
                "Enter/Esc return   ↑↓ scroll"
            };
            frame.render_widget(Paragraph::new(help), footer);
        })?;
        if let Event::Key(key) = event::read()?
            && key.kind == KeyEventKind::Press
        {
            match key.code {
                KeyCode::Char('y') if confirm => return Ok(true),
                KeyCode::Enter if !confirm => return Ok(false),
                KeyCode::Esc | KeyCode::Char('n' | 'q') => return Ok(false),
                KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => {
                    return Ok(false);
                }
                KeyCode::Down => scroll = scroll.saturating_add(1),
                KeyCode::Up => scroll = scroll.saturating_sub(1),
                _ => {}
            }
        }
    }
}
