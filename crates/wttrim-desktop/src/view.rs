use super::*;
use crate::theme::{MONO, Theme};
use wttrim_core::stop::protection;

// ---------- process ordering ----------

pub struct Line {
    pub id: Id,
    pub depth: usize,
}

pub enum Entry {
    Proc(Line),
    Stack { members: Vec<Id>, label: String },
    Protected,
}

/// Why a row cannot be marked; mirrors what stop validation would refuse.
pub fn markable(p: &ProcessRow) -> Result<(), &'static str> {
    if p.last_observed {
        return Err(
            "Matched only by where it was last seen. Stopping requires a current directory match.",
        );
    }
    match protection(&p.name) {
        Some(reason) => Err(reason),
        None => Ok(()),
    }
}

fn cpu_now(v: &Monitor, p: &ProcessRow) -> f32 {
    v.tracks
        .get(&(p.pid, p.start))
        .and_then(|t| t.cpu.back().copied())
        .unwrap_or(p.cpu.unwrap_or(0.))
}

pub fn entries(v: &Monitor, root: &Path) -> Vec<Entry> {
    let rows = v.rows(root);
    let id = |p: &ProcessRow| (p.pid, p.start);
    let pids: HashSet<u32> = rows.iter().map(|p| p.pid).collect();
    let children = |pid: u32, include: &dyn Fn(&ProcessRow) -> bool| -> Vec<&ProcessRow> {
        rows.iter()
            .filter(|c| c.parent == Some(pid) && c.pid != pid && include(c))
            .collect()
    };
    let mut out = Vec::new();
    match v.sort {
        Sort::Memory | Sort::Cpu => {
            let mut sorted: Vec<_> = rows.iter().collect();
            if v.sort == Sort::Memory {
                sorted.sort_by_key(|p| std::cmp::Reverse(p.memory_bytes));
            } else {
                sorted.sort_by(|a, b| cpu_now(v, b).total_cmp(&cpu_now(v, a)));
            }
            out.extend(sorted.into_iter().map(|p| {
                Entry::Proc(Line {
                    id: id(p),
                    depth: 0,
                })
            }));
        }
        Sort::Tree => {
            fn walk<'a>(
                p: &'a ProcessRow,
                d: usize,
                seen: &mut HashSet<u32>,
                out: &mut Vec<Entry>,
                kids: &dyn Fn(u32) -> Vec<&'a ProcessRow>,
            ) {
                if !seen.insert(p.pid) {
                    return;
                }
                out.push(Entry::Proc(Line {
                    id: (p.pid, p.start),
                    depth: d,
                }));
                for c in kids(p.pid) {
                    walk(c, d + 1, seen, out, kids);
                }
            }
            let mut seen = HashSet::new();
            let kids = |pid| children(pid, &|_| true);
            for p in rows
                .iter()
                .filter(|p| !p.parent.is_some_and(|q| pids.contains(&q)))
            {
                walk(p, 0, &mut seen, &mut out, &kids);
            }
            for p in rows {
                walk(p, 0, &mut seen, &mut out, &kids);
            }
        }
        Sort::Stacks => {
            let open = |p: &ProcessRow| protection(&p.name).is_none();
            let open_pids: HashSet<u32> = rows.iter().filter(|p| open(p)).map(|p| p.pid).collect();
            let mut seen = HashSet::new();
            for head in rows
                .iter()
                .filter(|p| open(p) && !p.parent.is_some_and(|q| open_pids.contains(&q)))
            {
                let mut members = Vec::new();
                let mut stack = vec![(head, 0usize)];
                while let Some((p, d)) = stack.pop() {
                    if !seen.insert(p.pid) {
                        continue;
                    }
                    members.push((p, d));
                    let mut kids = children(p.pid, &open);
                    kids.reverse();
                    stack.extend(kids.into_iter().map(|c| (c, d + 1)));
                }
                if members.len() > 1 {
                    let label = short_command(
                        v.commands
                            .get(&id(head))
                            .map(String::as_str)
                            .unwrap_or(&head.name),
                    );
                    out.push(Entry::Stack {
                        members: members.iter().map(|(p, _)| id(p)).collect(),
                        label,
                    });
                    out.extend(members.into_iter().map(|(p, d)| {
                        Entry::Proc(Line {
                            id: id(p),
                            depth: d + 1,
                        })
                    }));
                } else {
                    out.extend(members.into_iter().map(|(p, _)| {
                        Entry::Proc(Line {
                            id: id(p),
                            depth: 0,
                        })
                    }));
                }
            }
            // Cycles or unusual parent links: never drop a row.
            for p in rows.iter().filter(|p| open(p) && !seen.contains(&p.pid)) {
                out.push(Entry::Proc(Line {
                    id: id(p),
                    depth: 0,
                }));
            }
            let guarded: Vec<_> = rows.iter().filter(|p| !open(p)).collect();
            if !guarded.is_empty() {
                out.push(Entry::Protected);
                out.extend(guarded.into_iter().map(|p| {
                    Entry::Proc(Line {
                        id: id(p),
                        depth: 1,
                    })
                }));
            }
        }
    }
    out
}

pub fn ordered(v: &Monitor, root: &Path) -> Vec<Line> {
    entries(v, root)
        .into_iter()
        .filter_map(|e| match e {
            Entry::Proc(l) => Some(l),
            _ => None,
        })
        .collect()
}

/// First two words of a command, with paths reduced to file names: "npm start", "vite --port".
pub fn short_command(cmd: &str) -> String {
    let words: Vec<&str> = cmd
        .split_whitespace()
        .map(|w| w.rsplit(['/', '\\']).next().unwrap_or(w))
        .take(3)
        .collect();
    let mut s = words.join(" ");
    if s.len() > 40 {
        s.truncate(s.char_indices().nth(40).map_or(s.len(), |(i, _)| i));
        s.push('…');
    }
    s
}

/// A path for display, with the home folder shortened to `~`.
pub fn home_path(p: &Path) -> String {
    match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if p.starts_with(&home) => {
            format!("~/{}", p.strip_prefix(&home).unwrap_or(p).display())
        }
        _ => p.display().to_string(),
    }
}

// ---------- small components ----------

pub fn label(t: &Theme, s: &str) -> Div {
    div()
        .text_size(px(11.))
        .text_color(t.dim)
        .font_weight(FontWeight::MEDIUM)
        .child(s.to_uppercase())
}

pub fn mono(size: f32) -> Div {
    div().font_family(MONO).text_size(px(size))
}

pub fn kbd(t: &Theme, k: &str) -> Div {
    mono(11.)
        .bg(t.sink)
        .rounded(px(3.))
        .px(px(5.))
        .text_color(t.ink)
        .child(k.to_owned())
}

#[derive(Clone, Copy, PartialEq)]
pub enum Btn {
    Plain,
    Primary,
    Danger,
}

pub fn btn(
    t: &Theme,
    id: impl Into<ElementId>,
    text: impl Into<SharedString>,
    kind: Btn,
    enabled: bool,
) -> Stateful<Div> {
    let (bg, fg) = match kind {
        Btn::Plain => (t.sink, t.ink),
        Btn::Primary => (t.accent, t.on_accent),
        Btn::Danger => (t.stop, t.on_stop),
    };
    div()
        .id(id)
        .flex_shrink_0()
        .bg(bg)
        .text_color(fg)
        .rounded(px(4.))
        .px(px(12.))
        .py(px(5.))
        .when(kind != Btn::Plain, |d| d.font_weight(FontWeight::SEMIBOLD))
        .when(enabled, |d| {
            d.cursor_pointer().hover(move |s| s.opacity(0.85))
        })
        .when(!enabled, |d| d.opacity(0.5))
        .child(text.into())
}

pub fn link(t: &Theme, id: impl Into<ElementId>, text: impl Into<SharedString>) -> Stateful<Div> {
    let accent = t.accent;
    div()
        .id(id)
        .cursor_pointer()
        .text_color(accent)
        .hover(|s| s.opacity(0.8))
        .child(text.into())
}

pub fn checkbox(t: &Theme, checked: bool, partial: bool) -> Div {
    div()
        .size(px(14.))
        .flex_shrink_0()
        .rounded(px(3.))
        .border_1()
        .border_color(if checked || partial { t.accent } else { t.dim })
        .when(checked || partial, |d| d.bg(t.accent))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(10.))
        .text_color(t.on_accent)
        .child(if checked {
            "✓"
        } else if partial {
            "–"
        } else {
            ""
        })
}

fn swatch(color: Hsla) -> Div {
    div().size(px(8.)).flex_shrink_0().bg(color)
}

/// Bar sparkline over the most recent `cells` samples.
fn spark<'a>(
    values: impl DoubleEndedIterator<Item = &'a f32> + ExactSizeIterator,
    max: f32,
    color: Hsla,
    cells: usize,
    t: &Theme,
) -> Div {
    let vals: Vec<f32> = values.rev().take(cells).copied().collect();
    let pad = cells - vals.len();
    div()
        .flex()
        .items_end()
        .gap(px(1.))
        .h(px(12.))
        .flex_shrink_0()
        .children((0..cells).map(|i| {
            let v = if i < pad {
                None
            } else {
                vals.get(cells - 1 - i).copied()
            };
            let h = v.map_or(1., |v| (v / max.max(0.5)).clamp(0., 1.) * 11. + 1.);
            div()
                .w(px(3.))
                .h(px(h))
                .bg(if v.is_some() { color } else { t.sink })
        }))
}

fn seg<T: Copy + PartialEq + 'static>(
    t: &Theme,
    id: &'static str,
    items: &[(T, &'static str)],
    current: T,
    cx: &mut Context<Monitor>,
    on: fn(&mut Monitor, T, &mut Context<Monitor>),
) -> Div {
    let (raise, ink, dim, sink) = (t.raise, t.ink, t.dim, t.sink);
    div()
        .flex()
        .flex_shrink_0()
        .bg(sink)
        .rounded(px(5.))
        .p(px(2.))
        .children(items.iter().enumerate().map(|(i, &(value, text))| {
            let active = value == current;
            div()
                .id((id, i))
                .px(px(12.))
                .py(px(3.))
                .rounded(px(4.))
                .cursor_pointer()
                .text_color(if active { ink } else { dim })
                .when(active, |d| d.bg(raise).font_weight(FontWeight::SEMIBOLD))
                .when(!active, |d| d.hover(move |s| s.text_color(ink)))
                .child(text)
                .on_click(cx.listener(move |v, _, _, cx| {
                    on(v, value, cx);
                    cx.notify();
                }))
        }))
}

// ---------- main render ----------

impl Render for Monitor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = Theme::new(window.appearance());
        let bar = self.top_bar(&t, cx);
        let content: AnyElement = if let Some(err) = &self.error {
            div()
                .p(px(32.))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    div()
                        .text_size(px(16.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child("Unable to read worktrees"),
                )
                .child(mono(12.).text_color(t.stale).child(err.clone()))
                .child(div().text_color(t.dim).child(
                    "Open Settings with ⌘, (or the repository name above) to choose what to watch.",
                ))
                .into_any_element()
        } else if self.inv.is_none() {
            div()
                .p(px(32.))
                .text_color(t.dim)
                .child(self.status.clone().unwrap_or_default())
                .into_any_element()
        } else {
            div()
                .id("body")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                // Keep natural heights inside the scroll view; otherwise flex shrinks
                // them to the viewport and clips the process table.
                .child(self.machine_band(&t).flex_shrink_0())
                .child(self.resources(&t, cx).flex_shrink_0())
                .child(self.panes(&t, cx).flex_shrink_0())
                .into_any_element()
        };
        let overlay = if self.review.is_some() {
            Some(self.review_overlay(&t, cx))
        } else if self.settings_draft.is_some() {
            Some(self.settings_overlay(&t, cx))
        } else {
            None
        };
        div()
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .bg(t.bg)
            .text_color(t.ink)
            .text_size(px(13.))
            .track_focus(&self.focus)
            .on_key_down(cx.listener(Self::on_key))
            // Clicking rows or buttons must not leave the window without
            // keyboard focus, or shortcuts such as S and T stop working.
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|v, _, window, _| window.focus(&v.focus)),
            )
            .on_action(cx.listener(|v, _: &OpenSettings, _, cx| v.open_settings(cx)))
            .child(bar)
            .when_some(self.notice.clone(), |d, n| {
                d.child(div().px(px(16.)).py(px(6.)).text_color(t.stale).child(n))
            })
            .child(content)
            // Pinned below the scroll area so shortcuts stay visible.
            .when(self.inv.is_some() && self.error.is_none(), |d| {
                d.child(
                    self.footer(&t)
                        .flex_shrink_0()
                        .border_t_1()
                        .border_color(t.sink),
                )
            })
            .children(overlay)
    }
}

impl Monitor {
    fn on_key(&mut self, ev: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        let ks = &ev.keystroke;
        if ks.modifiers.platform || ks.modifiers.control {
            return;
        }
        if self.review.is_some() {
            self.review_key(ks, cx);
            return;
        }
        if self.settings_draft.is_some() {
            if ks.key == "escape" {
                self.settings_draft = None;
                cx.notify();
            }
            return;
        }
        if self.filtering {
            match ks.key.as_str() {
                "escape" => {
                    self.filter.clear();
                    self.filtering = false;
                    self.notice = None;
                }
                "backspace" => {
                    self.filter.pop();
                }
                "enter" => {
                    let q = self.filter.trim().trim_start_matches(':');
                    if let Ok(port) = q.parse::<u16>() {
                        self.find_port(port, cx);
                    } else {
                        self.filtering = false;
                    }
                }
                _ => {
                    if let Some(ch) = &ks.key_char
                        && !ch.chars().any(char::is_control)
                        && self.filter.len() < 64
                    {
                        self.filter.push_str(ch);
                    }
                }
            }
            cx.notify();
            return;
        }
        match ks.key.as_str() {
            "/" => self.filtering = true,
            "up" | "down" => {
                let down = ks.key == "down";
                if ks.modifiers.shift {
                    let order = self.sidebar_order();
                    let i = self
                        .selected
                        .as_ref()
                        .and_then(|s| order.iter().position(|r| r == s));
                    let j = match i {
                        Some(i) if down => (i + 1).min(order.len().saturating_sub(1)),
                        Some(i) => i.saturating_sub(1),
                        None => 0,
                    };
                    if let Some(r) = order.get(j).cloned() {
                        self.select_worktree(r, cx);
                    }
                } else if let Some(root) = self.selected.clone() {
                    let lines = ordered(self, &root);
                    let i = lines.iter().position(|l| Some(l.id) == self.proc_sel);
                    let j = match i {
                        Some(i) if down => (i + 1).min(lines.len().saturating_sub(1)),
                        Some(i) => i.saturating_sub(1),
                        None => 0,
                    };
                    self.proc_sel = lines.get(j).map(|l| l.id);
                }
            }
            "space" => {
                if let Some(id) = self.proc_sel {
                    self.toggle_mark(id);
                }
            }
            "s" if self.mode == Mode::Trim && !self.marks.is_empty() => self.review_processes(cx),
            "t" => self.set_mode(if self.mode == Mode::Trim {
                Mode::Monitor
            } else {
                Mode::Trim
            }),
            "o" | "," => self.open_settings(cx),
            "r" => self.refresh_docker(cx),
            "escape" => self.notice = None,
            _ => return,
        }
        cx.notify();
    }

    pub fn set_mode(&mut self, mode: Mode) {
        self.mode = mode;
        if mode == Mode::Monitor {
            self.marks.clear();
        }
    }

    fn set_res_view(&mut self, view: ResView, cx: &mut Context<Self>) {
        self.res_view = view;
        match view {
            ResView::Disk => {
                if let Some(r) = self.selected.clone()
                    && !self.disk.contains_key(&r)
                {
                    self.measure_disk(r, cx);
                }
            }
            ResView::Changes => self.compare(false),
            ResView::Containers => {}
        }
    }

    fn matches(&self, root: &Path) -> bool {
        let f = self.filter.trim().to_lowercase();
        if f.is_empty() || f.starts_with(':') || f.chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
        self.short(root).to_lowercase().contains(&f)
            || self
                .inv
                .as_ref()
                .and_then(|i| i.branches.get(root))
                .is_some_and(|b| b.to_lowercase().contains(&f))
    }

    fn groups(&self) -> (Vec<PathBuf>, Vec<PathBuf>, Vec<PathBuf>) {
        let Some(inv) = &self.inv else {
            return Default::default();
        };
        let mut running: Vec<_> = inv
            .groups
            .keys()
            .filter(|r| self.is_running(r))
            .cloned()
            .collect();
        running.sort_by_key(|r| {
            (
                self.repo_name(r),
                self.colors.get(r).copied().unwrap_or(usize::MAX),
            )
        });
        let removed = inv
            .groups
            .keys()
            .filter(|r| self.is_removed(r))
            .cloned()
            .collect();
        let quiet = inv
            .groups
            .keys()
            .filter(|r| !self.is_running(r) && !self.is_removed(r))
            .cloned()
            .collect();
        (running, removed, quiet)
    }

    fn sidebar_order(&self) -> Vec<PathBuf> {
        let (a, b, c) = self.groups();
        let mut out: Vec<_> = a.into_iter().chain(b).filter(|r| self.matches(r)).collect();
        if self.show_quiet {
            out.extend(c.into_iter().filter(|r| self.matches(r)));
        }
        out
    }

    fn color(&self, t: &Theme, root: &Path) -> Hsla {
        if self.is_removed(root) {
            return t.stale;
        }
        self.colors.get(root).map_or(t.other, |&i| t.series(i))
    }

    fn rss(&self, root: &Path) -> u64 {
        self.rows(root).iter().map(|p| p.memory_bytes).sum()
    }

    fn cpu(&self, root: &Path) -> f32 {
        self.wt_cpu
            .get(root)
            .and_then(|h| h.back().copied())
            .unwrap_or(0.)
    }

    fn docker_mem(&self, root: &Path) -> u64 {
        self.containers_for(root)
            .iter()
            .filter_map(|c| c.memory)
            .sum()
    }

    // ---------- top bar ----------

    fn top_bar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let count = self.inv.as_ref().map_or(0, |i| i.groups.len());
        let repo_name = match self.repo_count() {
            0 => "No repositories".to_owned(),
            1 => self
                .inv
                .as_ref()
                .and_then(|i| i.mains.values().next())
                .map(|m| self.repo_name(m))
                .unwrap_or_default(),
            n => format!("{n} repositories"),
        };
        let (sink, accent, dim, ink) = (t.sink, t.accent, t.dim, t.ink);
        let search = div()
            .id("search")
            .flex_1()
            .min_w(px(220.))
            .bg(sink)
            .rounded(px(5.))
            .px(px(10.))
            .py(px(6.))
            .border_1()
            .border_color(if self.filtering { accent } else { sink })
            .cursor_text()
            .overflow_hidden()
            .whitespace_nowrap()
            .child(if self.filter.is_empty() && !self.filtering {
                div().text_color(dim).child(
                    "Filter worktrees, or type :5173 and press Enter to find a port's owner   /",
                )
            } else if self.filter.is_empty() {
                div()
                    .text_color(dim)
                    .child("▏ type to filter · :port then Enter · Esc clears")
            } else {
                div().text_color(ink).child(format!(
                    "{}{}",
                    self.filter,
                    if self.filtering { "▏" } else { "" }
                ))
            })
            .on_click(cx.listener(|v, _, _, cx| {
                v.filtering = true;
                cx.notify();
            }));
        div()
            .flex()
            .items_center()
            .gap(px(16.))
            .px(px(16.))
            .py(px(10.))
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("worktreeTrim"),
            )
            .child(
                div()
                    .id("repo")
                    .cursor_pointer()
                    .text_color(dim)
                    .hover(move |s| s.text_color(ink))
                    .child(format!("{repo_name} · {count} worktrees"))
                    .on_click(cx.listener(|v, _, _, cx| v.open_settings(cx))),
            )
            .child(seg(
                t,
                "mode",
                &[(Mode::Monitor, "Monitor"), (Mode::Trim, "Trim")],
                self.mode,
                cx,
                |v, m, _| v.set_mode(m),
            ))
            .child(search)
            .child(
                btn(t, "open-settings", "Settings", Btn::Plain, true)
                    .on_click(cx.listener(|v, _, _, cx| v.open_settings(cx))),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(dim)
                    .child(if self.docker_reading {
                        "sampling every 2 s · reading Docker"
                    } else {
                        "sampling every 2 s"
                    }),
            )
    }

    // ---------- machine band ----------

    fn machine_band(&self, t: &Theme) -> Div {
        let (running, removed, _) = self.groups();
        let shown: Vec<PathBuf> = running.into_iter().chain(removed).collect();
        let total_cpu: f32 = shown.iter().map(|r| self.cpu(r)).sum::<f32>() + 0.0;

        // Stacked CPU columns, oldest left; first worktree at the bottom.
        let cols: Vec<Vec<(Hsla, f32)>> = (0..HISTORY)
            .map(|i| {
                shown
                    .iter()
                    .map(|r| {
                        let h = self.wt_cpu.get(r);
                        let len = h.map_or(0, |h| h.len());
                        let v = (i + len)
                            .checked_sub(HISTORY)
                            .and_then(|k| h.and_then(|h| h.get(k).copied()))
                            .unwrap_or(0.);
                        (self.color(t, r), v)
                    })
                    .collect()
            })
            .collect();
        let max = cols
            .iter()
            .map(|c| c.iter().map(|x| x.1).sum::<f32>())
            .fold(20f32, f32::max)
            * 1.1;
        let chart = div()
            .h(px(92.))
            .flex()
            .items_end()
            .gap(px(2.))
            .border_b_1()
            .border_color(t.sink)
            .children(cols.into_iter().map(|col| {
                div()
                    .flex_1()
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .children(
                        col.into_iter()
                            .rev()
                            .map(|(c, v)| div().h(px(v / max * 91.)).bg(c)),
                    )
            }));
        let cpu_legend = div()
            .flex()
            .flex_wrap()
            .gap_x(px(16.))
            .gap_y(px(4.))
            .text_size(px(12.))
            .children(shown.iter().map(|r| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(swatch(self.color(t, r)))
                    .child(self.short(r))
                    .child(
                        mono(12.)
                            .text_color(t.dim)
                            .child(format!("{:.1}%", self.cpu(r))),
                    )
            }));
        let cpu_panel = div()
            .w(relative(0.55))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_end()
                    .child(label(t, "CPU by worktree · last 80 s"))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(6.))
                            .child(
                                mono(20.)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(format!("{total_cpu:.1}%")),
                            )
                            .child(div().text_color(t.dim).child("of one core, attributed")),
                    ),
            )
            .child(chart)
            .child(cpu_legend);

        // Memory bar.
        let (total, used) = self.machine;
        let rss_all: u64 = shown.iter().map(|r| self.rss(r)).sum();
        let docker_all: u64 = match &self.docker {
            Some(Ok(all)) => all
                .iter()
                .filter(|c| c.root.is_some())
                .filter_map(|c| c.memory)
                .sum(),
            _ => 0,
        };
        let marked: Vec<&ProcessRow> = self
            .marks
            .iter()
            .filter_map(|id| self.find(*id).map(|x| x.1))
            .collect();
        let marked_mem: u64 = marked.iter().map(|p| p.memory_bytes).sum();
        let marked_cpu: f32 = marked.iter().map(|p| cpu_now(self, p)).sum::<f32>() + 0.0;
        let marked_ports: BTreeSet<u16> = marked
            .iter()
            .filter_map(|p| self.ports.get(&(p.pid, p.start)))
            .flatten()
            .copied()
            .collect();
        let docker_color = t.accent.opacity(0.45);
        let other = used.saturating_sub(rss_all + docker_all);
        let frac = |b: u64| {
            relative(if total == 0 {
                0.
            } else {
                b as f32 / total as f32
            })
        };
        let bar = |skip: bool| {
            div()
                .flex_1()
                .h(px(14.))
                .flex()
                .bg(t.sink)
                .overflow_hidden()
                .children(shown.iter().map(|r| {
                    let b: u64 = self
                        .rows(r)
                        .iter()
                        .filter(|p| !(skip && self.marks.contains(&(p.pid, p.start))))
                        .map(|p| p.memory_bytes)
                        .sum();
                    div().h_full().w(frac(b)).bg(self.color(t, r))
                }))
                .child(div().h_full().w(frac(docker_all)).bg(docker_color))
                .child(div().h_full().w(frac(other)).bg(t.other))
        };
        let pct = |b: u64| {
            if total == 0 {
                0
            } else {
                (b as f64 / total as f64 * 100.).round() as u64
            }
        };
        let trim = self.mode == Mode::Trim;
        let note: Div = if trim && !marked.is_empty() {
            div()
                .flex()
                .flex_wrap()
                .gap(px(4.))
                .child(
                    div()
                        .text_color(t.live)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(format!("Would return up to {}", mib(marked_mem))),
                )
                .child(format!(
                    "and about {marked_cpu:.1}% of a core{}. Machine use drops from {}% to {}%.",
                    if marked_ports.is_empty() {
                        String::new()
                    } else {
                        format!(", and free {}", ports_text(&marked_ports))
                    },
                    pct(used),
                    pct(used.saturating_sub(marked_mem))
                ))
        } else {
            div().text_color(t.dim).child(if trim {
                "Mark processes below to see what stopping them would give back."
            } else {
                "Watching only. Switch to Trim to mark processes."
            })
        };
        let mem_legend = div()
            .flex()
            .flex_wrap()
            .gap_x(px(16.))
            .gap_y(px(4.))
            .text_size(px(12.))
            .children(shown.iter().map(|r| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(swatch(self.color(t, r)))
                    .child(self.short(r))
                    .child(mono(12.).text_color(t.dim).child(mib(self.rss(r))))
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(swatch(docker_color))
                    .child("Docker, attributed")
                    .child(mono(12.).text_color(t.dim).child(mib(docker_all))),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(swatch(t.other))
                    .child("everything else")
                    .child(mono(12.).text_color(t.dim).child(mib(other))),
            );
        let mem_panel = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_end()
                    .child(label(t, &format!("Memory · {}", mib(total))))
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(px(6.))
                            .child(
                                mono(20.)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(mib(rss_all)),
                            )
                            .child(div().text_color(t.dim).child(format!(
                                "held by worktree processes · {}% of the machine in use",
                                pct(used)
                            ))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().w(px(74.)).text_color(t.dim).child("now"))
                    .child(bar(false)),
            )
            .when(trim && !marked.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .w(px(74.))
                                .text_color(t.live)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child("after stop"),
                        )
                        .child(bar(true)),
                )
            })
            .child(note)
            .child(mem_legend);
        div()
            .flex()
            .gap(px(28.))
            .px(px(16.))
            .pt(px(6.))
            .pb(px(18.))
            .child(cpu_panel)
            .child(mem_panel)
    }

    // ---------- checkout resources ----------

    fn resources(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(root) = self.selected.clone() else {
            return div();
        };
        let short = self.short(&root);
        let trim = self.mode == Mode::Trim;
        let head = div()
            .flex()
            .justify_between()
            .items_center()
            .pb(px(6.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Checkout resources"),
                    )
                    .child(mono(12.).text_color(t.dim).child(short.clone())),
            )
            .child(seg(
                t,
                "resview",
                &[
                    (ResView::Containers, "Containers"),
                    (ResView::Disk, "Checkout disk"),
                    (ResView::Changes, "Since last look"),
                ],
                self.res_view,
                cx,
                |v, r, cx| v.set_res_view(r, cx),
            ));
        let row = || {
            div()
                .flex()
                .items_center()
                .gap(px(18.))
                .px(px(12.))
                .py(px(9.))
        };
        let body: Div = match self.res_view {
            ResView::Containers => match &self.docker {
                None => div()
                    .text_color(t.dim)
                    .child("Reading the local Docker engine…"),
                Some(Err(e)) => div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_color(t.stale)
                            .child("Docker unavailable. This is not the same as no containers."),
                    )
                    .child(mono(12.).text_color(t.dim).child(e.clone())),
                Some(Ok(_)) => {
                    let cs = self.containers_for(&root);
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(mono(12.).child(format!(
                            "{short} · {} running · {} Docker-reported memory",
                            cs.len(),
                            mib(self.docker_mem(&root))
                        )))
                        .child(div().text_color(t.dim).child(
                            "Assigned by Compose working-directory label. Container memory is not added to host RSS.",
                        ))
                        .when(cs.is_empty(), |d| {
                            d.child(div().pt(px(8.)).text_color(t.dim).child("No running Compose containers matched this checkout."))
                        })
                        .children(cs.into_iter().enumerate().map(|(i, c)| {
                            let target = c.clone();
                            row()
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_baseline()
                                        .gap(px(8.))
                                        .child(div().font_weight(FontWeight::SEMIBOLD).child(c.service.clone().unwrap_or_else(|| c.name.clone())))
                                        .child(mono(12.).text_color(t.dim).truncate().child(c.name.clone())),
                                )
                                .child(mono(12.).child(format!(
                                    "{} · {}",
                                    c.memory.map_or("unavailable".into(), mib),
                                    &c.id[..12.min(c.id.len())]
                                )))
                                .child(if trim {
                                    btn(t, ("ctr", i), "Review stop", Btn::Plain, true)
                                        .on_click(cx.listener(move |v, _, _, cx| v.review_container(target.clone(), cx)))
                                        .into_any_element()
                                } else {
                                    div().w(px(90.)).text_right().text_color(t.dim).child("Running").into_any_element()
                                })
                        }))
                }
            },
            ResView::Disk => {
                let measure_root = root.clone();
                let again = link(t, "measure", "Measure again").on_click(
                    cx.listener(move |v, _, _, cx| v.measure_disk(measure_root.clone(), cx)),
                );
                match self.disk.get(&root) {
                    None => div().child(again),
                    Some(Disk::Measuring) => {
                        div().text_color(t.dim).child("Measuring checkout size…")
                    }
                    Some(Disk::Failed(e)) => div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_color(t.stale)
                                .child(format!("Unable to measure: {e}")),
                        )
                        .child(again),
                    Some(Disk::Ready {
                        bytes,
                        blockers,
                        removable,
                        note,
                    }) => {
                        let target = root.clone();
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(mono(12.).child(format!("{short} · {} · logical checkout size", mib(*bytes))))
                            .child(div().text_color(t.dim).child(
                                "Sum of file sizes, including ignored node_modules/ and target/. Not a prediction of freed disk. Removal keeps the branch, images and volumes.",
                            ))
                            .when_some(note.clone(), |d, n| d.child(div().text_color(t.dim).child(n)))
                            .children(blockers.iter().map(|b| div().text_color(t.stale).child(format!("Blocked: {b}"))))
                            .when(*removable && !trim, |d| {
                                d.child(div().text_color(t.dim).child("Eligible for removal. Switch to Trim to review."))
                            })
                            .child(
                                div()
                                    .pt(px(6.))
                                    .flex()
                                    .items_center()
                                    .gap(px(12.))
                                    .when(*removable && trim, |d| {
                                        d.child(
                                            btn(t, "remove", "Review checkout removal", Btn::Plain, true)
                                                .on_click(cx.listener(move |v, _, _, cx| v.review_checkout(target.clone(), cx))),
                                        )
                                    })
                                    .child(again),
                            )
                    }
                }
            }
            ResView::Changes => {
                let header = |text: String| {
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .pb(px(4.))
                        .child(text)
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(btn(t, "compare", "Compare again", Btn::Plain, true).on_click(cx.listener(|v, _, _, cx| {
                                    v.compare(false);
                                    cx.notify();
                                })))
                                .child(btn(t, "save", "Save current snapshot", Btn::Plain, true).on_click(cx.listener(|v, _, _, cx| {
                                    v.compare(true);
                                    v.notice = Some("Baseline saved in the repository's common Git directory.".into());
                                    cx.notify();
                                }))),
                        )
                };
                match &self.changes {
                    None => div().text_color(t.dim).child("Comparing…"),
                    Some(Changes::Failed(e)) => div().flex().flex_col().gap(px(4.)).child(header("Since last look".into())).child(div().text_color(t.stale).child(e.clone())),
                    Some(Changes::NoBaseline) => div()
                        .flex()
                        .flex_col()
                        .child(header("No saved baseline for this repository yet".into()))
                        .child(div().text_color(t.dim).child("Save a snapshot now; next time you open worktreeTrim, this view lists what started, stopped or changed memory.")),
                    Some(Changes::Since { age_s, rows }) => {
                        let ago = match age_s {
                            0..120 => "just now".to_owned(),
                            120..7200 => format!("{} min ago", age_s / 60),
                            7200..172800 => format!("{} h ago", age_s / 3600),
                            _ => format!("{} d ago", age_s / 86400),
                        };
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(header(format!("Repository changes since the saved snapshot, {ago}")))
                            .when(rows.is_empty(), |d| d.child(div().text_color(t.dim).child("No differences observed.")))
                            .children(rows.iter().map(|c| {
                                row()
                                    .child(div().w(px(220.)).flex_shrink_0().font_weight(FontWeight::SEMIBOLD).truncate().child(self.short(&c.root)))
                                    .child(div().flex_1().min_w_0().truncate().child(c.summary.clone()))
                                    .child(mono(12.).text_color(t.dim).child(c.id.clone().unwrap_or_default()))
                            }))
                    }
                }
            }
        };
        div()
            .bg(t.raise)
            .p(px(16.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(head)
            .child(body)
    }

    // ---------- panes ----------

    fn panes(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .min_h(px(540.))
            .bg(t.raise)
            .child(self.sidebar(t, cx))
            .child(self.main_pane(t, cx))
            .child(self.inspector(t, cx))
    }

    fn sidebar(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let (running, removed, quiet) = self.groups();
        let running: Vec<_> = running.into_iter().filter(|r| self.matches(r)).collect();
        let removed: Vec<_> = removed.into_iter().filter(|r| self.matches(r)).collect();
        let quiet: Vec<_> = quiet.into_iter().filter(|r| self.matches(r)).collect();
        let group = |text: &str, n: usize, color: Hsla| {
            div()
                .flex()
                .justify_between()
                .px(px(8.))
                .pt(px(14.))
                .pb(px(4.))
                .text_size(px(11.))
                .font_weight(FontWeight::MEDIUM)
                .text_color(color)
                .child(text.to_uppercase())
                .child(n.to_string())
        };
        let (sink, raise) = (t.sink, t.raise);
        let item = |idx: usize, r: &PathBuf, cx: &mut Context<Self>| {
            let selected = self.selected.as_ref() == Some(r);
            let color = self.color(t, r);
            let n = self.rows(r).len();
            let cs = self.containers_for(r).len();
            let hist = self.wt_cpu.get(r);
            let max = hist.map_or(5., |h| h.iter().copied().fold(5., f32::max));
            let target = r.clone();
            div()
                .id(("wt", idx))
                .w_full()
                .rounded(px(5.))
                .px(px(8.))
                .py(px(7.))
                .cursor_pointer()
                .overflow_hidden()
                .flex()
                .flex_col()
                .gap(px(2.))
                .when(selected, |d| d.bg(raise))
                .when(!selected, |d| d.hover(move |s| s.bg(sink)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(swatch(color))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(self.short(r)),
                        )
                        .child(mono(12.).child(mib(self.rss(r)))),
                )
                .child(
                    div()
                        .pl(px(16.))
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .font_family(MONO)
                        .text_size(px(11.))
                        .text_color(t.dim)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .child(match hist {
                            Some(h) => spark(h.iter(), max, color, 20, t),
                            None => div(),
                        })
                        .child(format!("{:.1}%", self.cpu(r)))
                        .child(format!("{n} proc"))
                        .when(cs > 0, |d| d.child(format!("{cs} ctr"))),
                )
                .when(self.is_removed(r), |d| {
                    d.child(
                        div()
                            .pl(px(16.))
                            .text_size(px(11.))
                            .text_color(t.stale)
                            .child("checkout removed"),
                    )
                })
                .on_click(cx.listener(move |v, _, _, cx| v.select_worktree(target.clone(), cx)))
        };
        let mut side = div()
            .w(px(272.))
            .flex_shrink_0()
            .bg(t.bg)
            .px(px(8.))
            .pt(px(6.))
            .pb(px(16.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(group("Running", running.len(), t.dim));
        if running.is_empty() {
            side = side.child(div().px(px(8.)).text_color(t.dim).child(
                if self.filter.is_empty() {
                    "Nothing attributed yet."
                } else {
                    "No match."
                },
            ));
        }
        // With several repositories, each run of worktrees gets its repository name.
        let multi = self.repo_count() > 1;
        let repo_header = |name: String| {
            div()
                .px(px(8.))
                .pt(px(8.))
                .pb(px(2.))
                .text_size(px(12.))
                .text_color(t.dim)
                .truncate()
                .child(name)
        };
        let mut last = None;
        for (i, r) in running.iter().enumerate() {
            let repo = self.repo_name(r);
            if multi && last.as_ref() != Some(&repo) {
                side = side.child(repo_header(repo.clone()));
            }
            last = Some(repo);
            side = side.child(item(i, r, cx));
        }
        if !removed.is_empty() {
            side = side.child(group("Checkout removed", removed.len(), t.stale));
            for (i, r) in removed.iter().enumerate() {
                side = side.child(item(1000 + i, r, cx));
            }
        }
        side = side
            .child(group("Nothing running", quiet.len(), t.dim))
            .child(
                div()
                    .id("quiet")
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .text_color(t.dim)
                    .hover(move |s| s.bg(sink))
                    .child(format!(
                        "{} {} worktrees",
                        if self.show_quiet { "Hide" } else { "Show" },
                        quiet.len()
                    ))
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.show_quiet = !v.show_quiet;
                        cx.notify();
                    })),
            );
        if self.show_quiet {
            let mut quiet = quiet;
            quiet.sort_by_key(|r| (self.repo_name(r), r.clone()));
            let mut last = None;
            for (i, r) in quiet.iter().enumerate() {
                let repo = self.repo_name(r);
                if multi && last.as_ref() != Some(&repo) {
                    side = side.child(repo_header(repo.clone()));
                }
                last = Some(repo);
                let selected = self.selected.as_ref() == Some(r);
                let target = r.clone();
                side = side.child(
                    div()
                        .id(("quiet-wt", i))
                        .pl(px(24.))
                        .pr(px(8.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .cursor_pointer()
                        .text_size(px(12.))
                        .truncate()
                        .text_color(if selected { t.ink } else { t.dim })
                        .when(selected, |d| d.bg(raise))
                        .hover(move |s| s.bg(sink))
                        .child(self.short(r))
                        .on_click(
                            cx.listener(move |v, _, _, cx| v.select_worktree(target.clone(), cx)),
                        ),
                );
            }
        }
        side
    }

    fn main_pane(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let Some(root) = self.selected.clone() else {
            return div().flex_1();
        };
        let rows = self.rows(&root);
        let trim = self.mode == Mode::Trim;
        let branch = self
            .inv
            .as_ref()
            .and_then(|i| i.branches.get(&root))
            .cloned()
            .unwrap_or_default();
        let ports: BTreeSet<u16> = rows
            .iter()
            .filter_map(|p| self.ports.get(&(p.pid, p.start)))
            .flatten()
            .copied()
            .collect();
        let stat = |name: &str, value: String| {
            div()
                .flex()
                .flex_col()
                .child(label(t, name))
                .child(mono(15.).font_weight(FontWeight::SEMIBOLD).child(value))
        };
        let cs = self.containers_for(&root).len();
        let head = div()
            .px(px(18.))
            .pt(px(14.))
            .pb(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(10.))
                    .child(
                        div()
                            .text_size(px(17.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(self.short(&root)),
                    )
                    .child(mono(12.).text_color(t.dim).child(branch))
                    .when(self.is_removed(&root), |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.stale)
                                .child("checkout removed"),
                        )
                    }),
            )
            .child(mono(12.).text_color(t.dim).child(home_path(&root)))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(26.))
                    .child(stat("Processes", rows.len().to_string()))
                    .child(stat("CPU", format!("{:.1}%", self.cpu(&root))))
                    .child(stat("Memory", mib(self.rss(&root))))
                    .child(stat(
                        "Containers",
                        match &self.docker {
                            Some(Ok(_)) if cs > 0 => {
                                format!("{cs} · {}", mib(self.docker_mem(&root)))
                            }
                            Some(Ok(_)) => "none".into(),
                            Some(Err(_)) => "unavailable".into(),
                            None => "…".into(),
                        },
                    ))
                    .child(stat(
                        "Listening",
                        if ports.is_empty() {
                            "none".into()
                        } else {
                            ports_text(&ports)
                        },
                    ))
                    .child(stat(
                        "Last commit",
                        self.commits
                            .get(&root)
                            .cloned()
                            .unwrap_or_else(|| "…".into()),
                    )),
            );
        let mut pane = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .pt(px(4.))
            .child(head);
        if rows.is_empty() {
            return pane.child(
                div()
                    .py(px(48.))
                    .px(px(18.))
                    .flex()
                    .justify_center()
                    .text_color(t.dim)
                    .child(if cs > 0 {
                        "No host process works in this checkout. Its containers are listed under Checkout resources."
                    } else {
                        "Nothing is running from this worktree."
                    }),
            );
        }
        pane = pane.child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(18.))
                .pb(px(6.))
                .child(label(t, "Order"))
                .child(seg(
                    t,
                    "sort",
                    &[
                        (Sort::Stacks, "Stacks"),
                        (Sort::Tree, "Tree"),
                        (Sort::Memory, "Memory"),
                        (Sort::Cpu, "CPU"),
                    ],
                    self.sort,
                    cx,
                    |v, s, _| v.sort = s,
                )),
        );

        // Column layout shared by header and rows.
        let cols = |stop: Option<AnyElement>,
                    process: AnyElement,
                    dir: AnyElement,
                    listen: AnyElement,
                    cpu: AnyElement,
                    mem: AnyElement,
                    up: AnyElement,
                    pid: AnyElement| {
            div()
                .flex()
                .items_center()
                .pr(px(10.))
                .when_some(stop, |d, s| {
                    d.child(div().w(px(56.)).pl(px(18.)).flex_shrink_0().child(s))
                })
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .pl(px(if trim { 6. } else { 18. }))
                        .child(process),
                )
                .child(div().w(px(128.)).flex_shrink_0().px(px(10.)).child(dir))
                .child(div().w(px(92.)).flex_shrink_0().px(px(10.)).child(listen))
                .child(div().w(px(136.)).flex_shrink_0().px(px(10.)).child(cpu))
                .child(
                    div()
                        .w(px(82.))
                        .flex_shrink_0()
                        .px(px(10.))
                        .flex()
                        .justify_end()
                        .child(mem),
                )
                .child(
                    div()
                        .w(px(60.))
                        .flex_shrink_0()
                        .px(px(10.))
                        .flex()
                        .justify_end()
                        .child(up),
                )
                .child(
                    div()
                        .w(px(70.))
                        .flex_shrink_0()
                        .px(px(10.))
                        .flex()
                        .justify_end()
                        .child(pid),
                )
        };
        let th = |s: &str| {
            div()
                .text_size(px(11.))
                .text_color(t.dim)
                .font_weight(FontWeight::MEDIUM)
                .child(s.to_owned())
                .into_any_element()
        };
        let mut table = div().flex().flex_col().pb(px(12.)).child(
            cols(
                trim.then(|| th("Stop")),
                th("Process"),
                th("Directory"),
                th("Listening"),
                th("CPU, last 40 s"),
                th("Memory"),
                th("Up"),
                th("PID"),
            )
            .py(px(6.)),
        );
        let (sel_bg, hover_bg) = (t.sel, t.bg);
        for (i, e) in entries(self, &root).into_iter().enumerate() {
            match e {
                Entry::Protected => {
                    table = table.child(
                        div()
                            .pl(px(18.))
                            .pt(px(12.))
                            .pb(px(4.))
                            .child(label(t, "Protected · never part of a stack")),
                    );
                }
                Entry::Stack {
                    members,
                    label: text,
                } => {
                    let ps: Vec<&ProcessRow> = members
                        .iter()
                        .filter_map(|id| self.find(*id).map(|x| x.1))
                        .collect();
                    let marked = members.iter().filter(|id| self.marks.contains(id)).count();
                    let markable_ids: Vec<Id> = ps
                        .iter()
                        .filter(|p| markable(p).is_ok())
                        .map(|p| (p.pid, p.start))
                        .collect();
                    let sp: BTreeSet<u16> = ps
                        .iter()
                        .filter_map(|p| self.ports.get(&(p.pid, p.start)))
                        .flatten()
                        .copied()
                        .collect();
                    let head_age = ps.first().map(|p| age(p.start)).unwrap_or_default();
                    let stop = trim.then(|| {
                        let all = !markable_ids.is_empty()
                            && markable_ids.iter().all(|id| self.marks.contains(id));
                        let ids = markable_ids.clone();
                        div()
                            .id(("stackmark", i))
                            .cursor_pointer()
                            .child(checkbox(t, all, marked > 0 && !all))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                let all = ids.iter().all(|id| v.marks.contains(id));
                                for id in &ids {
                                    if all {
                                        v.marks.remove(id);
                                    } else {
                                        v.marks.insert(*id);
                                    }
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    });
                    table = table.child(
                        cols(
                            stop,
                            div()
                                .flex()
                                .gap(px(8.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .child(
                                    mono(12.5)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .truncate()
                                        .child(text),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(t.dim)
                                        .child(format!("stack of {}", ps.len())),
                                )
                                .into_any_element(),
                            div().into_any_element(),
                            mono(12.)
                                .text_color(t.accent)
                                .child(ports_text(&sp))
                                .into_any_element(),
                            mono(12.)
                                .child(format!(
                                    "{:.1}%",
                                    (ps.iter().map(|p| cpu_now(self, p)).sum::<f32>() + 0.0)
                                ))
                                .into_any_element(),
                            mono(12.)
                                .child(mib(ps.iter().map(|p| p.memory_bytes).sum()))
                                .into_any_element(),
                            mono(12.)
                                .text_color(t.dim)
                                .child(head_age)
                                .into_any_element(),
                            div().into_any_element(),
                        )
                        .pt(px(12.))
                        .pb(px(5.)),
                    );
                }
                Entry::Proc(line) => {
                    let Some((_, p)) = self.find(line.id) else {
                        continue;
                    };
                    let id = line.id;
                    let selected = self.proc_sel == Some(id);
                    let guard = protection(&p.name).is_some();
                    let track = self.tracks.get(&id);
                    let grew =
                        track.is_some_and(|t| p.memory_bytes > t.mem0 + (8 << 20).max(t.mem0 / 10));
                    let dir = p
                        .cwd
                        .strip_prefix(&root)
                        .map(|d| {
                            if d.as_os_str().is_empty() {
                                ".".into()
                            } else {
                                d.display().to_string()
                            }
                        })
                        .unwrap_or_else(|_| home_path(&p.cwd));
                    let cmd = self.commands.get(&id).cloned().unwrap_or_default();
                    let stop = trim.then(|| match markable(p) {
                        Ok(()) => div()
                            .id(("mark", i))
                            .cursor_pointer()
                            .child(checkbox(t, self.marks.contains(&id), false))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.toggle_mark(id);
                                v.proc_sel = Some(id);
                                cx.notify();
                            }))
                            .into_any_element(),
                        Err(_) => div()
                            .text_size(px(11.))
                            .text_color(t.dim)
                            .child(if p.last_observed {
                                "last seen"
                            } else {
                                "protected"
                            })
                            .into_any_element(),
                    });
                    let cpu_cell = match track {
                        Some(tr) => {
                            let max = tr.cpu.iter().copied().fold(4., f32::max);
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(spark(tr.cpu.iter(), max, t.live, 20, t))
                                .child(mono(12.).child(format!("{:.1}%", cpu_now(self, p))))
                                .into_any_element()
                        }
                        None => mono(12.).child("…").into_any_element(),
                    };
                    let process = div()
                        .pl(px(line.depth as f32 * 18.))
                        .flex()
                        .gap(px(8.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .when(line.depth > 0, |d| {
                            d.child(mono(12.).text_color(t.dim.opacity(0.5)).child("└"))
                        })
                        .child(
                            mono(12.5)
                                .flex_shrink_0()
                                .when(!guard, |d| d.font_weight(FontWeight::SEMIBOLD))
                                .when(guard, |d| d.text_color(t.dim))
                                .child(p.name.clone()),
                        )
                        .child(mono(12.).text_color(t.dim).truncate().child(cmd));
                    let port_text = self.ports.get(&id).map(ports_text).unwrap_or_default();
                    table = table.child(
                        cols(
                            stop,
                            process.into_any_element(),
                            mono(12.)
                                .text_color(t.dim)
                                .truncate()
                                .child(dir)
                                .into_any_element(),
                            mono(12.)
                                .text_color(t.accent)
                                .truncate()
                                .child(port_text)
                                .into_any_element(),
                            cpu_cell,
                            div()
                                .flex()
                                .gap(px(4.))
                                .child(mono(12.).child(mib(p.memory_bytes)))
                                .when(grew, |d| d.child(div().text_color(t.stale).child("↑")))
                                .into_any_element(),
                            mono(12.)
                                .text_color(t.dim)
                                .child(age(p.start))
                                .into_any_element(),
                            mono(12.)
                                .text_color(t.dim)
                                .child(p.pid.to_string())
                                .into_any_element(),
                        )
                        .id(("row", i))
                        .py(px(5.))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(sel_bg))
                        .when(!selected, |d| d.hover(move |s| s.bg(hover_bg)))
                        .on_click(cx.listener(move |v, _, _, cx| {
                            v.proc_sel = Some(id);
                            cx.notify();
                        })),
                    );
                }
            }
        }
        pane = pane.child(table);
        if trim && !self.marks.is_empty() {
            let marked: Vec<&ProcessRow> = self
                .marks
                .iter()
                .filter_map(|id| self.find(*id).map(|x| x.1))
                .collect();
            let mp: BTreeSet<u16> = marked
                .iter()
                .filter_map(|p| self.ports.get(&(p.pid, p.start)))
                .flatten()
                .copied()
                .collect();
            pane =
                pane.child(
                    div()
                        .mt_auto()
                        .flex()
                        .items_center()
                        .gap(px(10.))
                        .px(px(18.))
                        .py(px(12.))
                        .bg(t.sel)
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .child(format!("{} marked", marked.len())),
                                )
                                .child(format!(
                                    "· up to {} back{}",
                                    mib(marked.iter().map(|p| p.memory_bytes).sum()),
                                    if mp.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" · frees {}", ports_text(&mp))
                                    }
                                )),
                        )
                        .child(btn(t, "clear", "Clear marks", Btn::Plain, true).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.marks.clear();
                                cx.notify();
                            }),
                        ))
                        .child(
                            btn(t, "review", "Review stop…", Btn::Primary, true)
                                .on_click(cx.listener(|v, _, _, cx| v.review_processes(cx))),
                        ),
                );
        }
        pane
    }

    fn inspector(&self, t: &Theme, cx: &mut Context<Self>) -> Div {
        let side = div()
            .w(px(304.))
            .flex_shrink_0()
            .bg(t.bg)
            .px(px(16.))
            .py(px(18.))
            .flex()
            .flex_col()
            .gap(px(16.));
        let Some((root, p)) = self.proc_sel.and_then(|id| self.find(id)) else {
            return side.child(div().text_color(t.dim).child(
                "Select a process to see why it is listed under this worktree, what it has been doing, and what stopping it would give back.",
            ));
        };
        let id = (p.pid, p.start);
        let section = |title: &str| div().flex().flex_col().gap(px(4.)).child(label(t, title));
        let ev = |mark: &str, color: Hsla, body: Div| {
            div()
                .flex()
                .gap(px(6.))
                .child(
                    div()
                        .w(px(12.))
                        .flex_shrink_0()
                        .font_weight(FontWeight::BOLD)
                        .text_color(color)
                        .child(mark.to_owned()),
                )
                .child(body.flex_1().min_w_0())
        };
        let rows = self.rows(root);
        let parent = p.parent.and_then(|q| rows.iter().find(|r| r.pid == q));
        let dir = p
            .cwd
            .strip_prefix(root)
            .map(|d| {
                if d.as_os_str().is_empty() {
                    ".".into()
                } else {
                    d.display().to_string()
                }
            })
            .unwrap_or_else(|_| home_path(&p.cwd));
        let track = self.tracks.get(&id);
        let (avg, peak) = track.map_or((0., 0.), |t| {
            (
                t.cpu.iter().sum::<f32>() / t.cpu.len().max(1) as f32 + 0.0,
                t.cpu.iter().copied().fold(0., f32::max),
            )
        });
        let window_s = track.map_or(0, |t| t.cpu.len() * 2);
        let grow = track.map_or(0i64, |t| p.memory_bytes as i64 - t.mem0 as i64);
        let ports = self.ports.get(&id);
        let stack = match entries(self, root).into_iter().find_map(|e| match e {
            Entry::Stack { members, label } if members.contains(&id) => {
                Some((members.len(), label))
            }
            _ => None,
        }) {
            Some(s) => Some(s),
            None => None,
        };
        let why = section("Why it is listed here")
            .child(if p.last_observed {
                ev("!", t.stale, div().child("Last seen with its working directory in this checkout. The directory no longer exists."))
            } else {
                ev(
                    "✓",
                    t.live,
                    div().flex().flex_wrap().gap(px(4.)).child("Its working directory is inside this worktree:").child(mono(12.).child(dir)),
                )
            })
            .child(ev(
                "·",
                t.dim,
                div().child(match parent {
                    Some(par) => format!("Started by {} {}. Context only; parentage does not assign ownership.", par.name, par.pid),
                    None => "Its parent is outside this worktree.".into(),
                }),
            ))
            .when_some(stack, |d, (n, l)| d.child(ev("·", t.dim, div().child(format!("Part of the {l} stack, {n} processes.")))));
        let reason = markable(p).err();
        let trim = self.mode == Mode::Trim;
        let marked = self.marks.contains(&id);
        let stopped = section("If stopped")
            .child(match reason {
                Some(r) => div().text_color(t.dim).child(r),
                None => div().child(format!(
                    "Returns up to {}{}. {} goes to this process only.",
                    mib(p.memory_bytes),
                    ports
                        .map(|s| format!(" and frees {}", ports_text(s)))
                        .unwrap_or_default(),
                    wttrim_core::stop::OPERATION
                        .split(' ')
                        .next()
                        .unwrap_or("Stop")
                )),
            })
            .when(reason.is_none(), |d| {
                d.child(if trim {
                    div()
                        .pt(px(4.))
                        .flex()
                        .child(
                            btn(
                                t,
                                "markbtn",
                                if marked { "Unmark" } else { "Mark for stop" },
                                Btn::Plain,
                                true,
                            )
                            .on_click(cx.listener(
                                move |v, _, _, cx| {
                                    v.toggle_mark(id);
                                    cx.notify();
                                },
                            )),
                        )
                        .into_any_element()
                } else {
                    div()
                        .text_color(t.dim)
                        .child("Switch to Trim to mark it.")
                        .into_any_element()
                })
            });
        side.child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    mono(14.)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(p.name.clone()),
                )
                .child(mono(12.).text_color(t.dim).child(format!(
                    "PID {} · up {}",
                    p.pid,
                    age(p.start)
                ))),
        )
        .child(why)
        .child(
            section("Command").child(
                mono(12.).bg(t.sink).p(px(8.)).child(
                    self.commands
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| "Command line unavailable".into()),
                ),
            ),
        )
        .child(
            section("Activity")
                .when_some(track, |d, tr| {
                    d.child(spark(tr.cpu.iter(), peak.max(4.), t.live, HISTORY, t).h(px(16.)))
                })
                .child(div().child(format!(
                    "Average {avg:.1}%, peak {peak:.1}% over the last {window_s} s."
                )))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .child(format!(
                            "{} resident{}",
                            mib(p.memory_bytes),
                            if grow > (8 << 20) { "," } else { ", steady." }
                        ))
                        .when(grow > (8 << 20), |d| {
                            d.child(div().text_color(t.stale).child(format!(
                                "up {} since this window opened.",
                                mib(grow as u64)
                            )))
                        }),
                ),
        )
        .child(section("Listening").child(match ports {
            Some(s) if !s.is_empty() => mono(12.).text_color(t.accent).child(ports_text(s)),
            _ => div().text_color(t.dim).child("No visible TCP listeners"),
        }))
        .child(stopped)
    }

    fn footer(&self, t: &Theme) -> Div {
        let n = self.inv.as_ref().map_or(0, |i| i.unavailable_cwd);
        let trim = self.mode == Mode::Trim;
        let keys = div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(kbd(t, "↑"))
            .child(kbd(t, "↓"))
            .child("process ·")
            .child(kbd(t, "⇧↑↓"))
            .child("worktree ·")
            .child(kbd(t, "/"))
            .child("search ·")
            .child(kbd(t, "T"))
            .child("trim ·")
            .child(kbd(t, "⌘,"))
            .child("settings")
            .when(trim, |d| {
                d.child("·")
                    .child(kbd(t, "Space"))
                    .child("mark ·")
                    .child(kbd(t, "S"))
                    .child("review stop")
            });
        div()
            .flex()
            .justify_between()
            .gap(px(20.))
            .px(px(16.))
            .py(px(10.))
            .text_size(px(12.))
            .text_color(t.dim)
            .child(format!(
                "{n} other processes on this machine expose no working directory, so they are not attributed to any worktree."
            ))
            .child(keys)
    }
}
