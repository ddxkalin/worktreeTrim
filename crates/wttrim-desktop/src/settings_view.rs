use super::*;
use crate::settings::{MAX_DEPTH, Settings};
use crate::theme::Theme;
use crate::view::{Btn, btn, checkbox, label, link, mono};

pub struct Draft {
    pub settings: Settings,
    /// `None` while discovery runs for the current draft.
    pub found: Option<Vec<PathBuf>>,
    scan: u64,
}

impl Monitor {
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.review.is_some() {
            return;
        }
        self.settings_draft = Some(Draft {
            settings: self.settings.clone(),
            found: None,
            scan: 0,
        });
        self.rescan(cx);
        cx.notify();
    }

    fn rescan(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.settings_draft else {
            return;
        };
        d.scan += 1;
        d.found = None;
        let scan = d.scan;
        let settings = d.settings.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { settings.repositories() })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(d) = &mut v.settings_draft
                    && d.scan == scan
                {
                    d.found = Some(found);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn edit_draft(&mut self, cx: &mut Context<Self>, f: impl FnOnce(&mut Settings)) {
        if let Some(d) = &mut self.settings_draft {
            f(&mut d.settings);
        }
        self.rescan(cx);
        cx.notify();
    }

    fn add_location(&mut self, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some("Watch".into()),
        });
        cx.spawn(async move |this, cx| {
            let result = paths.await;
            let _ = this.update(cx, |v, cx| match result {
                Ok(Ok(Some(paths))) => v.edit_draft(cx, |s| {
                    for p in paths {
                        let p = p.canonicalize().unwrap_or(p);
                        if !s.locations.contains(&p) {
                            s.locations.push(p);
                        }
                    }
                }),
                Ok(Err(e)) => {
                    v.notice = Some(format!("Unable to open folder picker: {e}"));
                    cx.notify();
                }
                _ => {}
            });
        })
        .detach();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.settings_draft.take() else {
            return;
        };
        self.settings = d.settings;
        if let Err(e) = self.settings.save() {
            self.notice = Some(format!(
                "Settings apply to this session but could not be saved: {e}"
            ));
        }
        self.override_repo = None;
        self.reload(cx);
        cx.notify();
    }

    pub fn settings_overlay(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let d = self.settings_draft.as_ref().expect("settings open");
        let s = &d.settings;
        let section = |title: &str| div().flex().flex_col().gap(px(6.)).child(label(t, title));
        let row = || {
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(12.))
                .py(px(7.))
                .bg(t.bg)
        };

        let locations = section("Watched locations")
            .child(div().text_color(t.dim).child(
                "Add single repositories, or parent folders such as ~/Documents/GitHub. Folders are searched for Git repositories; symlinks are not followed and only folders you add are read.",
            ))
            .when(s.locations.is_empty(), |d| d.child(div().text_color(t.stale).child("Nothing added yet.")))
            .children(s.locations.iter().enumerate().map(|(i, p)| {
                let target = p.clone();
                row()
                    .child(mono(12.).flex_1().min_w_0().truncate().child(p.display().to_string()))
                    .child(div().text_size(px(12.)).text_color(t.dim).child(if p.join(".git").exists() {
                        "repository"
                    } else {
                        "folder"
                    }))
                    .child(link(t, ("rm-loc", i), "Remove").on_click(cx.listener(move |v, _, _, cx| {
                        let target = target.clone();
                        v.edit_draft(cx, |s| s.locations.retain(|l| *l != target));
                    })))
            }))
            .child(
                div().flex().child(
                    btn(t, "add-loc", "Add folder or repository…", Btn::Plain, true)
                        .on_click(cx.listener(|v, _, _, cx| v.add_location(cx))),
                ),
            );

        let depth = s.depth;
        let depth_row = section("Search depth").child(
            div()
                .flex()
                .items_center()
                .gap(px(10.))
                .child(
                    btn(t, "depth-down", "−", Btn::Plain, depth > 1).when(depth > 1, |b| {
                        b.on_click(cx.listener(|v, _, _, cx| v.edit_draft(cx, |s| s.depth -= 1)))
                    }),
                )
                .child(
                    mono(15.)
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(depth.to_string()),
                )
                .child(
                    btn(t, "depth-up", "+", Btn::Plain, depth < MAX_DEPTH).when(
                        depth < MAX_DEPTH,
                        |b| {
                            b.on_click(
                                cx.listener(|v, _, _, cx| v.edit_draft(cx, |s| s.depth += 1)),
                            )
                        },
                    ),
                )
                .child(
                    div()
                        .text_color(t.dim)
                        .child("folder levels searched below each watched folder"),
                ),
        );

        let found = match &d.found {
            None => {
                section("Repositories found").child(div().text_color(t.dim).child("Searching…"))
            }
            Some(list) => section(&format!("Repositories found · {}", list.len()))
                .when(list.is_empty() && !s.locations.is_empty(), |d| {
                    d.child(
                        div()
                            .text_color(t.stale)
                            .child("No Git repositories within the search depth."),
                    )
                })
                .child(
                    div()
                        .id("found")
                        .max_h(px(220.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .children(list.iter().enumerate().map(|(i, p)| {
                            let target = p.clone();
                            row()
                                .child(
                                    mono(12.)
                                        .flex_1()
                                        .min_w_0()
                                        .truncate()
                                        .child(p.display().to_string()),
                                )
                                .child(link(t, ("exclude", i), "Exclude").on_click(cx.listener(
                                    move |v, _, _, cx| {
                                        let target = target.clone();
                                        v.edit_draft(cx, |s| s.excluded.push(target));
                                    },
                                )))
                        })),
                ),
        };

        let excluded = (!s.excluded.is_empty()).then(|| {
            section("Excluded").children(s.excluded.iter().enumerate().map(|(i, p)| {
                let target = p.clone();
                row()
                    .child(
                        mono(12.)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(t.dim)
                            .child(p.display().to_string()),
                    )
                    .child(link(t, ("include", i), "Include").on_click(cx.listener(
                        move |v, _, _, cx| {
                            let target = target.clone();
                            v.edit_draft(cx, |s| s.excluded.retain(|x| *x != target));
                        },
                    )))
            }))
        });

        let docker = s.docker;
        let docker_row = section("Docker").child(
            div()
                .id("docker-toggle")
                .flex()
                .items_center()
                .gap(px(8.))
                .cursor_pointer()
                .child(checkbox(t, docker, false))
                .child("Read Compose containers from the local Docker engine every 10 s")
                .on_click(cx.listener(|v, _, _, cx| {
                    if let Some(d) = &mut v.settings_draft {
                        d.settings.docker = !d.settings.docker;
                    }
                    cx.notify();
                })),
        );

        let note = self.override_repo.as_ref().map(|r| {
            div().text_color(t.stale).child(format!(
                "This window was opened for {} only. Saving switches it to the watched locations below.",
                r.display()
            ))
        });

        let can_save = !s.locations.is_empty();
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
                    .id("settings")
                    .w(px(680.))
                    .max_h(relative(0.88))
                    .overflow_y_scroll()
                    .bg(t.raise)
                    .rounded(px(8.))
                    .p(px(22.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        div()
                            .text_size(px(16.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .children(note)
                    .child(locations)
                    .child(depth_row)
                    .child(found)
                    .children(excluded)
                    .child(docker_row)
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                mono(11.)
                                    .text_color(t.dim)
                                    .child("Saved per user, never inside a repository"),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap(px(8.))
                                    .child(
                                        btn(t, "settings-cancel", "Cancel", Btn::Plain, true)
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                v.settings_draft = None;
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        btn(
                                            t,
                                            "settings-save",
                                            "Save and watch",
                                            Btn::Primary,
                                            can_save,
                                        )
                                        .when(
                                            can_save,
                                            |b| {
                                                b.on_click(
                                                    cx.listener(|v, _, _, cx| v.save_settings(cx)),
                                                )
                                            },
                                        ),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}
