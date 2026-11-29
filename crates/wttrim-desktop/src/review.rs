use super::*;
use crate::theme::Theme;
use crate::view::{Btn, btn, mono};
use wttrim_core::stop::{OPERATION, StopPlan, Target};

pub enum Kind {
    Processes(Vec<Id>),
    Container(Container),
    Checkout(PathBuf),
}

enum Op {
    Stop(StopPlan),
    Container(Docker, Container),
    Remove(Removal),
}

pub enum Phase {
    Preparing,
    Ready,
    Sending,
    Done(Vec<String>),
}

pub struct Review {
    kind: Kind,
    phase: Phase,
    op: Option<Op>,
    statuses: HashMap<u32, Option<String>>,
    lines: Vec<String>,
    error: Option<String>,
    typed: String,
}

impl Review {
    fn new(kind: Kind) -> Self {
        Self {
            kind,
            phase: Phase::Preparing,
            op: None,
            statuses: HashMap::new(),
            lines: Vec::new(),
            error: None,
            typed: String::new(),
        }
    }

    fn phrase(&self) -> Option<&'static str> {
        match self.kind {
            Kind::Processes(_) => None,
            Kind::Container(_) => Some("stop"),
            Kind::Checkout(_) => Some("remove"),
        }
    }

    fn can_confirm(&self) -> bool {
        matches!(self.phase, Phase::Ready)
            && self.op.is_some()
            && self.phrase().is_none_or(|p| self.typed == p)
            && match &self.kind {
                Kind::Processes(_) => self.statuses.values().any(Option::is_none),
                _ => true,
            }
    }
}

impl Monitor {
    pub fn review_processes(&mut self, cx: &mut Context<Self>) {
        let ids: Vec<Id> = self.marks.iter().copied().collect();
        let targets: Vec<Target> = ids
            .iter()
            .filter_map(|id| self.find(*id))
            .map(|(root, p)| Target::from_row(root.clone(), p))
            .collect();
        if targets.is_empty() {
            return;
        }
        self.review = Some(Review::new(Kind::Processes(ids)));
        let repos = self.repos.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let inv = wttrim_core::snapshot(&repos)?;
                    Ok::<_, std::io::Error>(StopPlan::preview(&inv, targets))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(r) = &mut v.review {
                    match result {
                        Ok(plan) => {
                            r.statuses = plan.statuses().into_iter().collect();
                            r.op = Some(Op::Stop(plan));
                        }
                        Err(e) => r.error = Some(e.to_string()),
                    }
                    r.phase = Phase::Ready;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn review_container(&mut self, target: Container, cx: &mut Context<Self>) {
        self.review = Some(Review::new(Kind::Container(target.clone())));
        let repos = self.repos.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let inv = wttrim_core::snapshot(&repos)?;
                    let docker = Docker::local()?;
                    let live = docker.running(&inv, false)?;
                    if target.root.is_none()
                        || !live
                            .iter()
                            .any(|c| c.id == target.id && c.root == target.root)
                    {
                        return Err(std::io::Error::other(
                            "the container exited or is no longer attributed to this checkout",
                        ));
                    }
                    Ok(Op::Container(docker, target))
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(r) = &mut v.review {
                    match result {
                        Ok(op) => r.op = Some(op),
                        Err(e) => r.error = Some(e.to_string()),
                    }
                    r.phase = Phase::Ready;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn review_checkout(&mut self, root: PathBuf, cx: &mut Context<Self>) {
        self.review = Some(Review::new(Kind::Checkout(root.clone())));
        let repo = self.main_of(&root);
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let inv = wttrim_core::snapshot(std::slice::from_ref(&repo))?;
                    let containers = Docker::local()?.running(&inv, false)?;
                    Removal::preview(&repo, &root, &inv, &containers)
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(r) = &mut v.review {
                    match result {
                        Ok(plan) => {
                            r.lines = vec![format!(
                                "{} logical size, including ignored target/ and node_modules/. Actual freed disk can differ.",
                                mib(plan.bytes)
                            )];
                            r.lines
                                .extend(plan.blockers.iter().map(|b| format!("Blocked: {b}")));
                            if plan.blockers.is_empty() {
                                r.op = Some(Op::Remove(plan));
                            }
                        }
                        Err(e) => r.error = Some(e.to_string()),
                    }
                    r.phase = Phase::Ready;
                    cx.notify();
                }
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.review.as_mut() else {
            return;
        };
        if !r.can_confirm() {
            return;
        }
        let Some(op) = r.op.take() else { return };
        r.phase = Phase::Sending;
        let repos = self.repos.clone();
        let removal_repo = match &r.kind {
            Kind::Checkout(root) => Some(root.clone()),
            _ => None,
        };
        let removal_repo = removal_repo
            .map(|root| self.main_of(&root))
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    match op {
                        Op::Stop(plan) => Ok(plan.execute(&repos)),
                        Op::Container(docker, c) => {
                            docker.stop(&c, &wttrim_core::snapshot(&repos)?).map(|()| {
                                vec![format!("Docker stopped {}. Its volumes remain.", c.name)]
                            })
                        }
                        Op::Remove(plan) => plan.execute(&removal_repo).map(|()| {
                            vec![
                                "Checkout removed with git worktree remove. The branch remains."
                                    .into(),
                            ]
                        }),
                    }
                })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(r) = &mut v.review {
                    r.phase =
                        Phase::Done(result.unwrap_or_else(|e| vec![format!("Not completed: {e}")]));
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn close_review(&mut self, cx: &mut Context<Self>) {
        let Some(r) = self.review.take() else { return };
        if matches!(r.phase, Phase::Sending) {
            self.review = Some(r);
            return;
        }
        if let Phase::Done(_) = r.phase {
            match r.kind {
                Kind::Processes(_) => self.marks.clear(),
                Kind::Container(_) => self.refresh_docker(cx),
                Kind::Checkout(root) => {
                    self.disk.remove(&root);
                    self.reload(cx);
                }
            }
        }
        cx.notify();
    }

    pub fn review_key(&mut self, ks: &Keystroke, cx: &mut Context<Self>) {
        let Some(r) = self.review.as_mut() else {
            return;
        };
        match ks.key.as_str() {
            "escape" => return self.close_review(cx),
            "enter" => {
                if matches!(r.phase, Phase::Done(_)) {
                    return self.close_review(cx);
                }
                return self.confirm(cx);
            }
            "backspace" => {
                r.typed.pop();
            }
            _ => {
                if r.phrase().is_some()
                    && matches!(r.phase, Phase::Ready)
                    && let Some(ch) = &ks.key_char
                    && !ch.chars().any(char::is_control)
                    && r.typed.len() < 16
                {
                    r.typed.push_str(ch);
                }
            }
        }
        cx.notify();
    }

    pub fn review_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let r = self.review.as_ref().expect("active review");
        let item = || {
            div()
                .bg(t.bg)
                .px(px(12.))
                .py(px(9.))
                .flex()
                .flex_col()
                .gap(px(2.))
        };
        let operation = OPERATION.split(' ').next().unwrap_or("Stop");
        let mut body = div().flex().flex_col().gap(px(14.));
        let title: String;
        match (&r.phase, &r.kind) {
            (Phase::Done(lines), _) => {
                title = "Results".into();
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(lines.iter().map(|l| {
                            let ok = l.contains("no longer observed")
                                || l.starts_with("Docker stopped")
                                || l.starts_with("Checkout removed");
                            item().child(
                                div()
                                    .text_color(if ok { t.live } else { t.stale })
                                    .child(format!("{} {l}", if ok { "✓" } else { "!" })),
                            )
                        })),
                );
                body = body.child(div().child("Everything else was left running."));
            }
            (_, Kind::Processes(ids)) => {
                title = "Review stop".into();
                let rows: Vec<(&PathBuf, &ProcessRow)> =
                    ids.iter().filter_map(|id| self.find(*id)).collect();
                let mem: u64 = rows.iter().map(|(_, p)| p.memory_bytes).sum();
                let ports: BTreeSet<u16> = rows
                    .iter()
                    .filter_map(|(_, p)| self.ports.get(&(p.pid, p.start)))
                    .flatten()
                    .copied()
                    .collect();
                body = body
                    .child(div().text_color(t.dim).child(
                        "Nothing has been stopped yet. Each target is rechecked when you confirm; any that changed or exited are skipped.",
                    ))
                    .child(div().flex().flex_col().gap(px(2.)).children(rows.iter().map(|(root, p)| {
                        let id = (p.pid, p.start);
                        let dir = p.cwd.strip_prefix(root).map(|d| d.display().to_string()).unwrap_or_default();
                        let status = match (&r.phase, r.statuses.get(&p.pid)) {
                            (Phase::Preparing, _) => div().text_color(t.dim).child("checking…"),
                            (_, Some(None)) => div().text_color(t.live).font_weight(FontWeight::SEMIBOLD).child("ready"),
                            (_, Some(Some(why))) => div().text_color(t.stale).child(format!("will skip: {why}")),
                            (_, None) => div().text_color(t.stale).child("will skip"),
                        };
                        item()
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(8.))
                                            .child(mono(12.5).font_weight(FontWeight::SEMIBOLD).child(p.name.clone()))
                                            .child(mono(12.).text_color(t.dim).child(format!("PID {}", p.pid)))
                                            .child(mono(12.).text_color(t.accent).child(self.ports.get(&id).map(ports_text).unwrap_or_default())),
                                    )
                                    .child(mono(12.).child(mib(p.memory_bytes))),
                            )
                            .child(mono(12.).text_color(t.dim).truncate().child(self.commands.get(&id).cloned().unwrap_or_default()))
                            .child(
                                div()
                                    .flex()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(div().text_color(t.dim).child(format!(
                                        "{operation} · {} / {} · up {}",
                                        self.short(root),
                                        if dir.is_empty() { ".".into() } else { dir },
                                        age(p.start)
                                    )))
                                    .child(status),
                            )
                    })));
                // Unmarked direct children of marked targets.
                let kids: Vec<(&ProcessRow, &ProcessRow)> = rows
                    .iter()
                    .flat_map(|(root, p)| {
                        self.rows(root)
                            .iter()
                            .filter(|c| {
                                c.parent == Some(p.pid)
                                    && !self.marks.contains(&(c.pid, c.start))
                                    && view::markable(c).is_ok()
                            })
                            .map(move |c| (*p, c))
                    })
                    .collect();
                let busy = !matches!(r.phase, Phase::Ready);
                body = body.children(kids.into_iter().enumerate().map(|(i, (p, c))| {
                    let cid = (c.pid, c.start);
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(8.))
                        .child(div().child(format!(
                            "{} {} was started by {} {} and is not marked.",
                            c.name, c.pid, p.name, p.pid
                        )))
                        .child(
                            btn(t, ("add", i), "Add to this stop", Btn::Plain, !busy).when(
                                !busy,
                                |b| {
                                    b.on_click(cx.listener(move |v, _, _, cx| {
                                        v.marks.insert(cid);
                                        v.review_processes(cx);
                                    }))
                                },
                            ),
                        )
                }));
                body = body.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap(px(4.))
                        .child(
                            div()
                                .text_color(t.live)
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(format!(
                                    "Returns up to {}{}.",
                                    mib(mem),
                                    if ports.is_empty() {
                                        String::new()
                                    } else {
                                        format!(" and frees {}", ports_text(&ports))
                                    }
                                )),
                        )
                        .child("Shared memory pages mean the real figure can be lower."),
                );
            }
            (_, Kind::Container(c)) => {
                title = format!(
                    "Stop {}?",
                    c.service.clone().unwrap_or_else(|| c.name.clone())
                );
                body = body.child(
                    item()
                        .child(mono(12.).child(format!("{} · {}", c.name, c.id)))
                        .child(mono(12.).text_color(t.dim).child(format!(
                            "Checkout: {}",
                            c.root.as_deref().map(view::home_path).unwrap_or_default()
                        ))),
                );
                body = body.child(div().child(format!(
                    "Docker reports {}. Only this container stops, with 10 seconds before forceful termination. The container and its volumes remain. Host RAM returned is not guaranteed.",
                    c.memory.map_or("no memory reading".into(), mib)
                )));
            }
            (_, Kind::Checkout(root)) => {
                title = format!("Remove {}?", self.short(root));
                body = body
                    .child(item().child(mono(12.).child(view::home_path(root))))
                    .child(div().child("git worktree remove deletes this directory. The branch, Docker images and volumes remain. Never forced."))
                    .children(r.lines.iter().map(|l| {
                        div().text_color(if l.starts_with("Blocked") { t.stale } else { t.ink }).child(l.clone())
                    }));
                if matches!(r.phase, Phase::Preparing) {
                    body =
                        body.child(div().text_color(t.dim).child(
                            "Checking status, upstream, ignored files and active workloads…",
                        ));
                }
            }
        }
        if let Some(e) = &r.error {
            body = body.child(div().text_color(t.stale).child(format!("Unavailable: {e}")));
        }
        if let (Some(phrase), Phase::Ready, true) = (r.phrase(), &r.phase, r.op.is_some()) {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .gap(px(4.))
                            .child("Type")
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(phrase))
                            .child("to confirm"),
                    )
                    .child(
                        mono(13.)
                            .bg(t.sink)
                            .border_1()
                            .border_color(t.accent)
                            .rounded(px(4.))
                            .px(px(8.))
                            .py(px(6.))
                            .child(format!("{}▏", r.typed)),
                    ),
            );
        }
        let done = matches!(r.phase, Phase::Done(_));
        let sending = matches!(r.phase, Phase::Sending);
        let eligible = r.statuses.values().filter(|s| s.is_none()).count();
        let confirm_text = match (&r.kind, sending) {
            (_, true) => "Sending…".to_owned(),
            (Kind::Processes(_), _) => format!(
                "Stop {eligible} process{}",
                if eligible == 1 { "" } else { "es" }
            ),
            (Kind::Container(_), _) => "Stop container".into(),
            (Kind::Checkout(_), _) => "Remove checkout".into(),
        };
        let can = r.can_confirm();
        let acts = div()
            .flex()
            .justify_end()
            .gap(px(8.))
            .when(done, |d| {
                d.child(
                    btn(t, "done", "Done", Btn::Primary, true)
                        .on_click(cx.listener(|v, _, _, cx| v.close_review(cx))),
                )
            })
            .when(!done, |d| {
                d.child(
                    btn(t, "cancel", "Cancel", Btn::Plain, !sending)
                        .on_click(cx.listener(|v, _, _, cx| v.close_review(cx))),
                )
                .child(
                    btn(t, "confirm", confirm_text, Btn::Danger, can).when(can, |b| {
                        b.on_click(cx.listener(|v, _, _, cx| v.confirm(cx)))
                    }),
                )
            });
        div()
            .absolute()
            .inset_0()
            .bg(t.scrim)
            .flex()
            .items_center()
            .justify_center()
            .occlude()
            .child(
                div()
                    .id("dialog")
                    .w(px(640.))
                    .max_h(relative(0.86))
                    .overflow_y_scroll()
                    .bg(t.raise)
                    .rounded(px(8.))
                    .p(px(22.))
                    .flex()
                    .flex_col()
                    .gap(px(14.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(body)
                    .child(acts),
            )
            .into_any_element()
    }
}
