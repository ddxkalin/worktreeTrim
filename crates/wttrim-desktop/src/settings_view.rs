use super::*;
use crate::settings::{MAX_DEPTH, Settings};
use crate::theme::Theme;
use crate::view::{Btn, btn, checkbox, label, link, mono};
use std::path::Path;

/// Home as `~`, and long paths shortened from the front so the
/// distinguishing end stays visible.
fn show_path(p: &Path) -> String {
    let text = match std::env::var_os("HOME").map(PathBuf::from) {
        Some(home) if p.starts_with(&home) => {
            format!("~/{}", p.strip_prefix(&home).unwrap_or(p).display())
        }
        _ => p.display().to_string(),
    };
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > 64 {
        format!("…{}", chars[chars.len() - 63..].iter().collect::<String>())
    } else {
        text
    }
}

/// A found repository relative to the watched folder that contains it.
fn show_found(p: &Path, locations: &[PathBuf]) -> String {
    locations
        .iter()
        .filter(|l| p.starts_with(l) && p != l.as_path())
        .max_by_key(|l| l.components().count())
        .and_then(|l| p.strip_prefix(l).ok())
        .map(|rel| rel.display().to_string())
        .unwrap_or_else(|| show_path(p))
}

pub struct Draft {
    pub settings: Settings,
    /// `None` while discovery runs for the current draft.
    pub found: Option<Vec<PathBuf>>,
    scan: u64,
    browsing: bool,
    error: Option<String>,
}

impl Monitor {
    pub fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.review.is_some() || self.settings_draft.is_some() {
            return;
        }
        self.settings_draft = Some(Draft {
            settings: self.settings.clone(),
            found: None,
            scan: 0,
            browsing: false,
            error: None,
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
        let requested = settings.clone();
        cx.spawn(async move |this, cx| {
            let found = cx
                .background_spawn(async move { settings.repositories() })
                .await;
            let _ = this.update(cx, |v, cx| {
                if let Some(d) = &mut v.settings_draft
                    && d.scan == scan
                    && d.settings.locations == requested.locations
                    && d.settings.excluded == requested.excluded
                    && d.settings.depth == requested.depth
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

    fn browse_location(&mut self, replace: Option<PathBuf>, cx: &mut Context<Self>) {
        let Some(draft) = &mut self.settings_draft else {
            return;
        };
        if draft.browsing {
            return;
        }
        draft.browsing = true;
        draft.error = None;
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: replace.is_none(),
            prompt: Some("Select Folder".into()),
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = paths.await;
            let _ = this.update(cx, |v, cx| {
                let Some(draft) = &mut v.settings_draft else {
                    return;
                };
                if !draft.browsing {
                    return;
                }
                draft.browsing = false;
                match result {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => v.edit_draft(cx, |s| {
                        if let Some(old) = replace {
                            s.locations.retain(|p| *p != old);
                        }
                        for p in paths {
                            let p = p.canonicalize().unwrap_or(p);
                            if !s.locations.contains(&p) {
                                s.locations.push(p);
                            }
                        }
                    }),
                    Ok(Err(e)) => {
                        draft.error = Some(format!("Could not open the folder picker: {e}"));
                    }
                    _ => {}
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_settings(&mut self, cx: &mut Context<Self>) {
        let Some(d) = &mut self.settings_draft else {
            return;
        };
        if d.browsing {
            return;
        }
        if let Err(e) = d.settings.save() {
            d.error = Some(format!("Could not save settings: {e}"));
            cx.notify();
            return;
        }
        self.settings = d.settings.clone();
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

        let browse = btn(t, "browse", "Browse folders…", Btn::Primary, !d.browsing)
            .when(!d.browsing, |button| {
                button.on_click(cx.listener(|v, _, _, cx| v.browse_location(None, cx)))
            });
        let locations = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(label(t, "Watched locations"))
                    .child(browse),
            )
            .child(
                div()
                    .text_color(t.dim)
                    .child("Choose a Git repository or a folder that contains several projects."),
            )
            .when(s.locations.is_empty(), |d| {
                d.child(row().text_color(t.dim).child("No folders selected yet."))
            })
            .children(s.locations.iter().enumerate().map(|(i, p)| {
                let target = p.clone();
                let replace = p.clone();
                row()
                    .rounded(px(5.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                div().font_weight(FontWeight::SEMIBOLD).truncate().child(
                                    p.file_name()
                                        .unwrap_or(p.as_os_str())
                                        .to_string_lossy()
                                        .into_owned(),
                                ),
                            )
                            .child(mono(11.).text_color(t.dim).truncate().child(show_path(p))),
                    )
                    .child(
                        btn(t, ("change-loc", i), "Change…", Btn::Plain, !d.browsing).when(
                            !d.browsing,
                            |button| {
                                button.on_click(cx.listener(move |v, _, _, cx| {
                                    v.browse_location(Some(replace.clone()), cx)
                                }))
                            },
                        ),
                    )
                    .child(link(t, ("rm-loc", i), "Remove").on_click(cx.listener(
                        move |v, _, _, cx| {
                            let target = target.clone();
                            v.edit_draft(cx, |s| s.locations.retain(|l| *l != target));
                        },
                    )))
            }));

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
                                        .child(show_found(p, &s.locations)),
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
                            .child(show_found(p, &s.locations)),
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

        let can_save = !d.browsing;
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
                    .bg(t.raise)
                    .rounded(px(8.))
                    .p(px(22.))
                    .flex()
                    .flex_col()
                    .gap(px(18.))
                    .child(
                        div()
                            .text_size(px(20.))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Settings"),
                    )
                    .child(
                        div()
                            .id("settings-body")
                            .min_h_0()
                            .overflow_y_scroll()
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .children(note)
                            .child(locations.flex_shrink_0())
                            .child(depth_row.flex_shrink_0())
                            .child(found.flex_shrink_0())
                            .children(excluded.map(|section| section.flex_shrink_0()))
                            .child(docker_row.flex_shrink_0()),
                    )
                    .children(
                        d.error
                            .as_ref()
                            .map(|error| div().text_color(t.stale).child(error.clone())),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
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
