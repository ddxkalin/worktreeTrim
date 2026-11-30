use super::*;
use ratatui::prelude::*;
use ratatui::widgets::{
    Block, Borders, Clear, List, ListItem, ListState, Paragraph, Row, Sparkline, Table, TableState,
    Wrap,
};

const WIDE: u16 = 112;
const ACCENT: Color = Color::LightCyan;
const TRIM: Color = Color::LightYellow;
const MUTED: Color = Color::Gray;
const SELECTED: Style = Style::new().add_modifier(Modifier::REVERSED);

#[derive(Default)]
pub(super) struct Scroll {
    trees: ListState,
    processes: TableState,
    pub resource: u16,
    pub inspector: u16,
}

impl Scroll {
    pub fn reset_workload(&mut self) {
        self.processes = TableState::default();
        self.resource = 0;
        self.inspector = 0;
    }
}

fn mib(bytes: u64) -> String {
    format!("{:.1} MiB", bytes as f64 / 1_048_576.0)
}

fn pane_title(title: &str, focused: bool) -> Line<'_> {
    Line::from(Span::styled(
        if focused {
            format!("▸ {title}")
        } else {
            format!("  {title}")
        },
        Style::default()
            .fg(if focused { ACCENT } else { MUTED })
            .bold(),
    ))
}

fn shortcuts<'a>(keys: &[(&'a str, &'a str)]) -> Line<'a> {
    let mut spans = Vec::new();
    for &(key, action) in keys {
        spans.push(Span::raw("  "));
        spans.push(Span::styled(key, Style::new().bold()));
        spans.push(Span::styled(action, Style::new().fg(MUTED)));
    }
    Line::from(spans)
}

fn paragraph<'a>(frame: &mut Frame, area: Rect, text: impl Into<Text<'a>>, scroll: &mut u16) {
    if area.is_empty() {
        return;
    }
    let widget = Paragraph::new(text).wrap(Wrap { trim: false });
    *scroll = (*scroll).min(
        widget
            .line_count(area.width)
            .saturating_sub(area.height as usize)
            .min(u16::MAX as usize) as u16,
    );
    frame.render_widget(widget.scroll((*scroll, 0)), area);
}

impl App {
    pub(super) fn render(&mut self, frame: &mut Frame) {
        let screen = frame.area();
        let wide = screen.width >= WIDE;
        let summary = if screen.height < 15 {
            0
        } else if wide {
            3
        } else {
            4
        };
        let footer_rows = if screen.height >= 9 { 2 } else { 1 };
        let notice_rows = u16::from(!self.notice.is_empty() && screen.height >= 10);
        let search = match &self.search {
            Some(query) => Some(format!("  / {query}▏  Enter apply · Esc cancel")),
            None if !self.filter.is_empty() => {
                Some(format!("  Filter: {}   Esc clear", self.filter))
            }
            None => None,
        };
        let [header, overview, body, notice, footer] = Layout::vertical([
            Constraint::Length(1 + u16::from(search.is_some())),
            Constraint::Length(summary),
            Constraint::Min(1),
            Constraint::Length(notice_rows),
            Constraint::Length(footer_rows),
        ])
        .areas(screen);
        let (mode, mode_color, status) = if self.trim {
            (" TRIM ", TRIM, format!("{} marked", self.marked.len()))
        } else {
            (" MONITOR ", ACCENT, "Read-only".into())
        };
        let mut title = vec![Line::from(vec![
            Span::styled("  worktreeTrim  ", Style::new().bold()),
            Span::styled(mode, Style::new().fg(mode_color).bold().reversed()),
            Span::styled(format!("  {status}"), Style::new().fg(MUTED)),
        ])];
        if let Some(search) = search {
            title.push(Line::raw(search));
        }
        frame.render_widget(Paragraph::new(title), header);
        if summary > 0 {
            self.overview(frame, overview, wide);
        }
        if wide {
            let [trees, work, inspector] = Layout::horizontal([
                Constraint::Length(23),
                Constraint::Min(52),
                Constraint::Length(31),
            ])
            .areas(body);
            self.render_trees(frame, trees);
            let border = Block::default()
                .borders(Borders::LEFT | Borders::RIGHT)
                .border_style(Style::new().fg(Color::DarkGray));
            let inner = border.inner(work).inner(Margin::new(1, 0));
            frame.render_widget(border, work);
            self.render_workload(frame, inner);
            self.render_inspector(frame, inspector.inner(Margin::new(1, 0)));
        } else {
            match self.pane {
                Pane::Worktrees => self.render_trees(frame, body),
                Pane::Workloads => self.render_workload(frame, body),
                Pane::Inspector => self.render_inspector(frame, body),
            }
        }
        frame.render_widget(
            Paragraph::new(clean(&self.notice)).fg(Color::Yellow),
            notice,
        );
        let primary = if self.trim {
            shortcuts(&[
                ("Space", " mark"),
                ("s", " review"),
                ("t", " Monitor"),
                ("q", " quit"),
            ])
        } else {
            shortcuts(&[("/", " filter / :port"), ("t", " Trim"), ("q", " quit")])
        };
        let secondary = shortcuts(match (self.pane, self.tab) {
            (Pane::Worktrees, _) => &[
                ("1–3 / Tab", " focus"),
                ("↑↓", " move"),
                ("Enter", " workloads"),
                ("p", " ports"),
            ],
            (Pane::Workloads, Tab::Processes) => &[
                ("1–3 / Tab", " focus"),
                ("↑↓", " move"),
                ("Enter", " details"),
                ("p", " ports"),
            ],
            (Pane::Inspector, Tab::Processes) => &[
                ("1–3 / Tab", " focus"),
                ("↑↓", " scroll"),
                ("Enter", " details"),
                ("p", " ports"),
            ],
            _ => &[("1–3 / Tab", " focus"), ("↑↓", " scroll"), ("p", " ports")],
        });
        frame.render_widget(Paragraph::new(vec![primary, secondary]), footer);
    }

    fn overview(&self, frame: &mut Frame, area: Rect, wide: bool) {
        let usage = self
            .inventory
            .groups
            .values()
            .map(|ps| cpu(ps))
            .sum::<f32>();
        let host = mib(self.inventory.groups.values().map(|ps| rss(ps)).sum());
        let docker = match &self.docker {
            _ if self.docker_job.is_some() => "reading…".into(),
            None => "press d to sample".into(),
            Some(Err(_)) => "unavailable".into(),
            Some(Ok(rows)) => {
                let mut sum = 0;
                let mut measured = 0;
                let mut matched = 0;
                for c in rows.iter().filter(|c| c.root.is_some()) {
                    matched += 1;
                    if let Some(bytes) = c.memory {
                        sum += bytes;
                        measured += 1;
                    }
                }
                if matched > 0 && measured == 0 {
                    "memory unavailable".into()
                } else if measured != matched {
                    format!("{} · {measured}/{matched} measured", mib(sum))
                } else {
                    format!("{} · {matched} matched", mib(sum))
                }
            }
        };
        let metrics = [
            ("CPU", format!("{usage:.1}% of one core")),
            ("Host RSS", host),
            ("Docker RAM", docker),
        ];
        if wide {
            let [cpu, host, docker, graph] = Layout::horizontal([
                Constraint::Length(24),
                Constraint::Length(21),
                Constraint::Length(34),
                Constraint::Min(1),
            ])
            .areas(area);
            for ((label, value), column) in metrics.into_iter().zip([cpu, host, docker]) {
                frame.render_widget(
                    Paragraph::new(vec![
                        Line::styled(format!("  {label}"), Style::new().fg(MUTED)),
                        Line::styled(format!("  {value}"), Style::new().bold()),
                    ]),
                    column,
                );
            }
            let [caption, chart, _] = Layout::vertical([
                Constraint::Length(1),
                Constraint::Length(1),
                Constraint::Min(0),
            ])
            .areas(graph);
            let visible = usize::from(chart.width);
            frame.render_widget(
                Line::styled(
                    format!("CPU HISTORY · up to {} s", visible.min(40) * 2),
                    Style::new().fg(MUTED),
                ),
                caption,
            );
            let history: Vec<_> = self
                .history
                .iter()
                .skip(self.history.len().saturating_sub(visible))
                .copied()
                .collect();
            frame.render_widget(
                Sparkline::default()
                    .data(&history)
                    .bar_set(ratatui::symbols::bar::Set {
                        empty: "·",
                        ..ratatui::symbols::bar::NINE_LEVELS
                    })
                    .style(Style::new().fg(ACCENT)),
                chart,
            );
        } else {
            let lines = metrics.map(|(label, value)| {
                Line::from(vec![
                    Span::styled(format!("  {label:<10}  "), Style::new().fg(MUTED)),
                    Span::styled(value, Style::new().bold()),
                ])
            });
            frame.render_widget(Paragraph::new(lines.to_vec()), area);
        }
    }

    fn render_trees(&mut self, frame: &mut Frame, area: Rect) {
        let [head, table, hint] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Min(1),
            Constraint::Length(1),
        ])
        .areas(area);
        let focused = self.pane == Pane::Worktrees;
        frame.render_widget(pane_title("1 Worktrees", focused), head);
        let mut current = None;
        let mut previous = None;
        let mut entries = Vec::new();
        let roots = self.roots();
        for root in roots {
            let group = (
                self.active(root),
                self.inventory.mains.get(root).unwrap_or(root),
            );
            if previous != Some(group) {
                let suffix = if group.0 { "" } else { " · quiet" };
                entries.push(
                    ListItem::new(format!("{}{suffix}", name(group.1)))
                        .style(Style::new().fg(MUTED).bold()),
                );
                previous = Some(group);
            }
            let rows = &self.inventory.groups[root];
            let suffix = if rows.is_empty() {
                if group.0 {
                    " · Docker".into()
                } else {
                    String::new()
                }
            } else {
                format!(" · {}", rows.len())
            };
            let text = if root == group.1 {
                "main checkout".into()
            } else {
                name(root)
            };
            if Some(root) == self.root.as_ref() {
                current = Some(entries.len());
            }
            entries.push(ListItem::new(format!(" {text}{suffix}")));
        }
        if entries.is_empty() {
            entries.push(ListItem::new(if self.filter.is_empty() {
                " No active worktrees"
            } else {
                " No worktrees match"
            }));
        }
        self.scroll.trees.select(current);
        frame.render_stateful_widget(
            List::new(entries)
                .highlight_style(if focused {
                    SELECTED
                } else {
                    Style::new().bold()
                })
                .highlight_symbol("› ")
                .highlight_spacing(ratatui::widgets::HighlightSpacing::Always),
            table,
            &mut self.scroll.trees,
        );
        let quiet = self
            .inventory
            .groups
            .keys()
            .filter(|r| !self.active(r))
            .count();
        frame.render_widget(
            Paragraph::new(format!(
                " a {} quiet ({quiet})",
                if self.quiet { "hide" } else { "show" }
            ))
            .fg(MUTED),
            hint,
        );
    }

    fn render_workload(&mut self, frame: &mut Frame, area: Rect) {
        let [heading, identity_area, tabs, body] = Layout::vertical([
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Length(1),
            Constraint::Min(1),
        ])
        .areas(area);
        frame.render_widget(
            pane_title("2 Workloads", self.pane == Pane::Workloads),
            heading,
        );
        let Some(root) = &self.root else {
            let message = if self.filter.is_empty() {
                "No active checkout selected. Press 1, then a to show quiet worktrees."
            } else {
                "No checkout selected. Press Esc to clear the filter."
            };
            frame.render_widget(Paragraph::new(message).wrap(Wrap { trim: true }), body);
            return;
        };
        let branch = self
            .inventory
            .branches
            .get(root)
            .map_or("unknown branch".into(), |s| clean(s));
        frame.render_widget(
            Line::from(vec![
                Span::styled(name(root), Style::new().bold()),
                Span::styled(format!("  ·  {branch}"), Style::new().fg(MUTED)),
            ]),
            identity_area,
        );
        frame.render_widget(
            Line::from(
                [
                    (Tab::Processes, " w Processes "),
                    (Tab::Containers, " d Docker "),
                    (Tab::Changes, " c Since last look "),
                ]
                .map(|(tab, title)| {
                    Span::styled(
                        title,
                        if self.tab == tab {
                            SELECTED.bold()
                        } else {
                            Style::new().fg(MUTED)
                        },
                    )
                })
                .to_vec(),
            ),
            tabs,
        );
        match self.tab {
            Tab::Processes => self.render_processes(frame, body),
            Tab::Containers => {
                let text = if self.docker_job.is_some() {
                    "Reading Docker memory…".into()
                } else {
                    match &self.docker {
                        None => "Press d to read Docker memory.".into(),
                        Some(Err(e)) => format!(
                            "Docker unavailable: {}\n\nPress d to retry.",
                            clean(&e.to_string())
                        ),
                        Some(Ok(rows)) => {
                            let lines = rows
                                .iter()
                                .filter(|c| c.root.as_ref() == Some(root))
                                .map(|c| {
                                    format!(
                                        "{} · {}\n  Docker RAM: {}",
                                        clean(c.service.as_deref().unwrap_or(&c.name)),
                                        clean(&c.name),
                                        c.memory.map_or("unavailable".into(), mib)
                                    )
                                })
                                .collect::<Vec<_>>();
                            if lines.is_empty() {
                                "No running Compose containers matched this checkout.".into()
                            } else {
                                format!(
                                    "Matched by Compose working-directory label.\n\n{}",
                                    lines.join("\n\n")
                                )
                            }
                        }
                    }
                };
                paragraph(frame, body, text, &mut self.scroll.resource);
            }
            Tab::Changes => {
                let text = if self
                    .changes_job
                    .as_ref()
                    .is_some_and(|(repo, _)| Some(repo) == self.repo())
                {
                    "Reading saved baseline…".into()
                } else {
                    self.changes
                        .as_ref()
                        .filter(|(repo, _)| Some(repo) == self.repo())
                        .map_or(
                            "Press c to read the saved comparison.".into(),
                            |(_, lines)| {
                                lines
                                    .iter()
                                    .map(|s| clean(s))
                                    .collect::<Vec<_>>()
                                    .join("\n")
                            },
                        )
                };
                paragraph(frame, body, text, &mut self.scroll.resource);
            }
        }
    }

    fn render_processes(&mut self, frame: &mut Frame, area: Rect) {
        let ordered = process_order(self.processes());
        if ordered.is_empty() {
            frame.render_widget(
                Paragraph::new(" No observed host processes for this checkout."),
                area,
            );
            return;
        }
        let show_ports = area.width >= 52;
        let show_cpu = area.width >= 35;
        let show_rss = area.width >= 24;
        let index = ordered
            .iter()
            .position(|(p, _)| Some(identity(p)) == self.process);
        let mut headers = vec!["Process".to_owned()];
        let mut widths = vec![Constraint::Fill(1)];
        for (show, label, width) in [
            (show_rss, "PID", 8),
            (show_ports, "TCP", 7),
            (show_cpu, "CPU", 7),
            (show_rss, "RSS", 12),
        ] {
            if show {
                headers.push(format!("{label:>width$}", width = usize::from(width)));
                widths.push(Constraint::Length(width));
            }
        }
        let rows = ordered
            .iter()
            .map(|(p, depth)| {
                let marker =
                    if !self.trim {
                        ""
                    } else if self.marked.iter().any(|t| {
                        Some(&t.root) == self.root.as_ref() && (t.pid, t.start) == identity(p)
                    }) {
                        "[x] "
                    } else if p.last_observed || stop::protection(&p.name).is_some() {
                        " -  "
                    } else {
                        "[ ] "
                    };
                let indent = if *depth == 0 {
                    String::new()
                } else {
                    format!("{}↳ ", " ".repeat((*depth - 1).min(4)))
                };
                let suffix = if p.last_observed {
                    " · last observed"
                } else {
                    ""
                };
                let mut cells = vec![format!("{marker}{indent}{}{suffix}", clean(&p.name))];
                if show_rss {
                    cells.push(format!("{:>8}", p.pid));
                }
                if show_ports {
                    let port = self
                        .ports
                        .get(&identity(p))
                        .and_then(|ports| ports.first())
                        .map_or_else(
                            || {
                                if self.ports_known {
                                    "—".into()
                                } else {
                                    "…".into()
                                }
                            },
                            |port| format!(":{port}"),
                        );
                    cells.push(format!("{port:>7}"));
                }
                if show_cpu {
                    cells.push(p.cpu.map_or("      —".into(), |c| format!("{c:>6.1}%")));
                }
                if show_rss {
                    cells.push(format!("{:>12}", mib(p.memory_bytes)));
                }
                Row::new(cells)
            })
            .collect::<Vec<_>>();
        self.scroll.processes.select(index);
        frame.render_stateful_widget(
            Table::new(rows, widths)
                .header(Row::new(headers).style(Style::new().fg(MUTED)))
                .row_highlight_style(if self.pane == Pane::Workloads {
                    SELECTED
                } else {
                    Style::new().bold()
                })
                .highlight_symbol("› ")
                .highlight_spacing(ratatui::widgets::HighlightSpacing::Always),
            area,
            &mut self.scroll.processes,
        );
    }

    fn render_inspector(&mut self, frame: &mut Frame, area: Rect) {
        let [head, body] =
            Layout::vertical([Constraint::Length(1), Constraint::Min(1)]).areas(area);
        frame.render_widget(
            pane_title("3 Inspector", self.pane == Pane::Inspector),
            head,
        );
        let text = if let (Some(root), Some(p)) = (&self.root, self.process()) {
            let owner = if p.last_observed {
                "Last observed CWD (checkout missing)"
            } else {
                "Matched CWD inside checkout"
            };
            let command = self
                .command
                .as_ref()
                .filter(|(id, _)| *id == identity(p))
                .map_or("Enter to read the command", |(_, cmd)| cmd);
            let ports = self.ports.get(&identity(p)).map_or_else(
                || {
                    if self.ports_known {
                        "No visible listeners".into()
                    } else {
                        "Press p to look up ports".into()
                    }
                },
                |ports| {
                    ports
                        .iter()
                        .map(|p| format!(":{p}"))
                        .collect::<Vec<_>>()
                        .join(" ")
                },
            );
            let section = Style::new().fg(MUTED).bold();
            let cwd = match p.cwd.strip_prefix(root) {
                Ok(relative) if relative.as_os_str().is_empty() => "CWD: checkout root".into(),
                Ok(relative) => format!("CWD relative to checkout: {relative:?}"),
                Err(_) => format!("CWD: {:?}", p.cwd),
            };
            let mut lines = vec![
                Line::styled(
                    format!("{} · PID {}", clean(&p.name), p.pid),
                    Style::new().bold(),
                ),
                Line::raw(format!("{} host RSS", mib(p.memory_bytes))),
                Line::raw(format!("TCP: {ports}")),
                Line::default(),
                Line::styled("Command", section),
                Line::raw(clean(command)),
                Line::default(),
                Line::styled("Ownership", section),
                Line::raw(owner),
                Line::raw(cwd),
                Line::raw(format!("Checkout: {root:?}")),
            ];
            if let Some(pid) = p.parent {
                lines.push(Line::styled(
                    format!("Parent PID {pid} · context only"),
                    Style::new().fg(MUTED),
                ));
            }
            if let Some(reason) = stop::protection(&p.name) {
                lines.push(Line::default());
                lines.push(Line::styled(reason, Style::new().fg(TRIM)));
            }
            Text::from(lines)
        } else if let Some(root) = &self.root {
            Text::raw(format!("No host process selected.\n\nCheckout: {root:?}"))
        } else {
            Text::raw("Choose a worktree with 1, then a process with 2.")
        };
        paragraph(frame, body, text, &mut self.scroll.inspector);
    }

    pub(super) fn review(
        &mut self,
        terminal: &mut ratatui::DefaultTerminal,
        title: &str,
        lines: &[String],
        confirm: bool,
    ) -> io::Result<bool> {
        let mut scroll = 0;
        let text = lines
            .iter()
            .map(|s| clean(s))
            .collect::<Vec<_>>()
            .join("\n\n");
        loop {
            terminal.draw(|frame| {
                let screen = frame.area();
                let area = if screen.width >= 74 && screen.height >= 14 {
                    self.render(frame);
                    screen.centered(
                        Constraint::Length(screen.width.min(90) - 4),
                        Constraint::Percentage(75),
                    )
                } else {
                    screen
                };
                frame.render_widget(Clear, area);
                let block = Block::bordered()
                    .title(title)
                    .border_style(Style::new().fg(if confirm { TRIM } else { ACCENT }));
                let [body, footer] = Layout::vertical([Constraint::Min(1), Constraint::Length(2)])
                    .areas(block.inner(area));
                frame.render_widget(block, area);
                paragraph(frame, body, text.as_str(), &mut scroll);
                let keys = if confirm {
                    "y confirm eligible targets · Esc/n cancel · ↑↓ scroll"
                } else {
                    "Enter/Esc return · ↑↓ scroll"
                };
                frame.render_widget(Paragraph::new(keys).wrap(Wrap { trim: false }), footer);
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
}
