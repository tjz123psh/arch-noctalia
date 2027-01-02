use std::time::Instant;

use cpui::{Color, IconName, Ui};
use serde_json::{Map, json};

use crate::palette::Palette;
use crate::state::{AppState, WindowEntry, WorkspaceEntry, clean_text, valid_id};
use crate::views::{
    ViewAction, action_chip, card, icon_button, mac_group, page_header, rise_dir, section_title,
};

pub fn workspace_idx_label(ws_id: Option<&str>, workspaces: &[WorkspaceEntry]) -> Option<String> {
    let id = ws_id?;
    if let Some(ws) = workspaces.iter().find(|w| w.id == id) {
        if let Some(name) = ws.name.as_deref().filter(|s| !s.is_empty()) {
            return Some(format!("{} ({})", ws.idx, name));
        }
        return Some(ws.idx.to_string());
    }
    Some(id.to_string())
}

pub struct WindowsView {
    query: String,
    confirm_close_id: Option<String>,
    confirm_close_title: String,
    entered_at: Instant,
}

impl WindowsView {
    pub fn new() -> Self {
        Self {
            query: String::new(),
            confirm_close_id: None,
            confirm_close_title: String::new(),
            entered_at: Instant::now(),
        }
    }

    pub fn on_show(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn reset_anim(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn handle_escape(&mut self) -> bool {
        if self.confirm_close_id.is_some() {
            self.confirm_close_id = None;
            self.confirm_close_title.clear();
            return true;
        }
        false
    }

    pub fn on_hide(&mut self) {
        self.confirm_close_id = None;
        self.confirm_close_title.clear();
    }

    pub fn ui(
        &mut self,
        ui: &mut Ui<'_>,
        pal: &Palette,
        state: &AppState,
        slide_dir: f32,
        reduced_motion: bool,
        actions: &mut Vec<ViewAction>,
    ) {
        let sys = &state.system;
        let ms = self.entered_at.elapsed().as_secs_f32() * 1000.0;
        let mut animating = false;

        let (hy, ho, ha) = rise_dir(ms, 0, slide_dir, reduced_motion);
        animating |= ha;
        ui.column()
            .w_fill()
            .offset(0.0, hy)
            .opacity(ho)
            .children(|ui| {
                page_header(pal, ui, "窗口", |ui| {
                    ui.text(format_args!("{} 个", sys.windows.len()))
                        .text_size(12)
                        .tabular_nums(true)
                        .text_color(pal.fg_dim);
                    if icon_button(ui, IconName::Refresh, "刷新窗口列表", true) {
                        actions.push(ViewAction::Send {
                            action: "refresh".into(),
                            values: Map::new(),
                        });
                    }
                });
            });

        // Search pill bar (matching previews/windows.png)
        let (qy, qo, qa) = rise_dir(ms, 1, slide_dir, reduced_motion);
        animating |= qa;
        ui.row()
            .w_fill()
            .px(10)
            .py(3)
            .gap(6)
            .items_center()
            .bg(pal.field)
            .rounded(12)
            .border(1, pal.accent_line.alpha(0.65))
            .offset(0.0, qy)
            .opacity(qo)
            .children(|ui| {
                ui.icon(IconName::Search).size(15).text_color(pal.fg_dim);
                ui.text_input(&mut self.query)
                    .w_fill()
                    .unframed()
                    .clearable()
                    .placeholder("搜索应用或窗口");
            });

        // Workspace & tiling actions card (matching previews/windows.png)
        let (wy, wo, wa) = rise_dir(ms, 2, slide_dir, reduced_motion);
        animating |= wa;
        ui.column()
            .w_fill()
            .offset(0.0, wy)
            .opacity(wo)
            .children(|ui| {
                card(pal, ui, 12, 10, |ui| {
                    section_title(pal, ui, "工作区与平铺调度");
                    ui.row().w_fill().gap(6).children(|ui| {
                        for idx in 1..=6i64 {
                            let ws = sys.workspaces.iter().find(|w| w.idx == idx);
                            let focused = ws.is_some_and(|w| w.is_focused);
                            let active = ws.is_some_and(|w| w.is_active);
                            let bg = if focused {
                                pal.accent_soft
                            } else {
                                pal.field
                            };
                            let border = if focused {
                                pal.accent_line
                            } else if active {
                                pal.border_strong
                            } else {
                                pal.border
                            };
                            let fg = if focused {
                                pal.accent
                            } else if ws.is_some() {
                                pal.fg
                            } else {
                                pal.fg_faint
                            };
                            if action_chip(
                                ui,
                                &idx.to_string(),
                                bg,
                                pal.field_hover,
                                border,
                                fg,
                                9,
                                32,
                                true,
                            ) {
                                let mut m = Map::new();
                                m.insert("kind".into(), json!("focus-workspace"));
                                m.insert("idx".into(), json!(idx));
                                actions.push(ViewAction::Send {
                                    action: "niri-action".into(),
                                    values: m,
                                });
                            }
                        }
                    });
                    ui.row().w_fill().gap(8).children(|ui| {
                        if action_chip(
                            ui,
                            "全屏切换",
                            pal.field,
                            pal.field_hover,
                            pal.border,
                            pal.fg,
                            10,
                            32,
                            true,
                        ) {
                            let mut m = Map::new();
                            m.insert("kind".into(), json!("fullscreen-window"));
                            actions.push(ViewAction::Send {
                                action: "niri-action".into(),
                                values: m,
                            });
                        }
                        if action_chip(
                            ui,
                            "窗口居中",
                            pal.field,
                            pal.field_hover,
                            pal.border,
                            pal.fg,
                            10,
                            32,
                            true,
                        ) {
                            let mut m = Map::new();
                            m.insert("kind".into(), json!("center-column"));
                            actions.push(ViewAction::Send {
                                action: "niri-action".into(),
                                values: m,
                            });
                        }
                    });
                });
            });

        // Inline close confirmation bar
        if let Some(cid) = self.confirm_close_id.clone() {
            card(pal, ui, 10, 8, |ui| {
                ui.text(format_args!(
                    "关闭窗口「{}」？",
                    clean_text(&self.confirm_close_title, 48)
                ))
                .text_size(12)
                .font_bold()
                .text_color(pal.fg);
                ui.row().w_fill().gap(8).children(|ui| {
                    if ui.button("取消").small().ghost().w_fill().clicked() {
                        self.confirm_close_id = None;
                        self.confirm_close_title.clear();
                    }
                    if ui.button("确认关闭").danger().small().w_fill().clicked() {
                        if valid_id(&cid) {
                            let mut m = Map::new();
                            m.insert("id".into(), json!(cid));
                            actions.push(ViewAction::Send {
                                action: "window-close".into(),
                                values: m,
                            });
                        }
                        self.confirm_close_id = None;
                        self.confirm_close_title.clear();
                    }
                });
            });
        }

        if let Some(err) = sys.windows_error.as_deref().filter(|s| !s.is_empty()) {
            ui.text(err).text_size(12).text_color(pal.danger);
        }

        let q = self.query.trim().to_lowercase();
        let filtered: Vec<&WindowEntry> = sys
            .windows
            .iter()
            .filter(|w| {
                q.is_empty()
                    || w.title.to_lowercase().contains(&q)
                    || w.app_id.to_lowercase().contains(&q)
            })
            .collect();

        // Unified macOS grouped window list with focused left accent stripe
        let (ly, lo, la) = rise_dir(ms, 3, slide_dir, reduced_motion);
        animating |= la;
        ui.column()
            .w_fill()
            .offset(0.0, ly)
            .opacity(lo)
            .children(|ui| {
                mac_group(pal, ui, |ui| {
                    if filtered.is_empty() {
                        ui.column().w_fill().py(24).items_center().gap(4).children(|ui| {
                            ui.text(if q.is_empty() {
                                "当前没有打开的窗口"
                            } else {
                                "没有匹配的窗口"
                            })
                            .text_size(13)
                            .text_color(pal.fg_dim);
                        });
                    } else {
                        for (i, w) in filtered.iter().enumerate() {
                            let ws_lbl =
                                workspace_idx_label(w.workspace_id.as_deref(), &sys.workspaces)
                                    .unwrap_or_else(|| "—".into());
                            let title = clean_text(&w.title, 80);
                            let app = clean_text(&w.app_id, 32);
                            let subtitle = if w.focused {
                                format!(
                                    "{} · 工作区 {ws_lbl} · 当前",
                                    if app.is_empty() { "window" } else { &app }
                                )
                            } else {
                                format!(
                                    "{} · 工作区 {ws_lbl}",
                                    if app.is_empty() { "window" } else { &app }
                                )
                            };
                            let hover = pal.row_hover;
                            ui.key(&w.id, |ui| {
                                let (_, row_resp) = ui
                                    .row()
                                    .w_fill()
                                    .pr(10)
                                    .py(8)
                                    .gap(10)
                                    .items_center()
                                    .bg(if w.focused {
                                        pal.accent_soft.alpha(0.10)
                                    } else {
                                        Color::hex(0).alpha(0.0)
                                    })
                                    .when(i > 0, |r| r.border_t(1, pal.separator))
                                    .border_l(
                                        3,
                                        if w.focused {
                                            pal.accent
                                        } else {
                                            Color::hex(0).alpha(0.0)
                                        },
                                    )
                                    .hover(move |s| s.bg(hover))
                                    .children_with_response(|ui| {
                                        ui.row().pl(8).children(|ui| {
                                            ui.icon(IconName::Layers).size(16).text_color(
                                                if w.focused {
                                                    pal.accent
                                                } else {
                                                    pal.fg_dim
                                                },
                                            );
                                        });
                                        ui.column().w_fill().gap(2).children(|ui| {
                                            ui.text(&title)
                                                .text_size(13)
                                                .text_color(pal.fg)
                                                .truncate();
                                            ui.text(subtitle)
                                                .text_size(11)
                                                .text_color(pal.fg_dim)
                                                .truncate();
                                        });
                                        if action_chip(
                                            ui,
                                            "×",
                                            pal.field,
                                            pal.danger_soft,
                                            pal.border,
                                            pal.fg_dim,
                                            9,
                                            30,
                                            false,
                                        ) && valid_id(&w.id)
                                        {
                                            if state.config.confirm_window_close {
                                                self.confirm_close_id = Some(w.id.clone());
                                                self.confirm_close_title = title;
                                            } else {
                                                let mut m = Map::new();
                                                m.insert("id".into(), json!(w.id));
                                                actions.push(ViewAction::Send {
                                                    action: "window-close".into(),
                                                    values: m,
                                                });
                                            }
                                        }
                                    });
                                if row_resp.clicked() && valid_id(&w.id) {
                                    let mut m = Map::new();
                                    m.insert("id".into(), json!(w.id));
                                    actions.push(ViewAction::Send {
                                        action: "window-focus".into(),
                                        values: m,
                                    });
                                }
                            });
                        }
                    }
                });
            });

        if animating {
            ui.request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_workspace_id_to_idx_and_name() {
        let ws = vec![
            WorkspaceEntry {
                id: "9".into(),
                idx: 1,
                name: None,
                output: None,
                is_active: true,
                is_focused: true,
            },
            WorkspaceEntry {
                id: "14".into(),
                idx: 2,
                name: Some("dev".into()),
                output: None,
                is_active: false,
                is_focused: false,
            },
        ];
        assert_eq!(workspace_idx_label(Some("9"), &ws).as_deref(), Some("1"));
        assert_eq!(
            workspace_idx_label(Some("14"), &ws).as_deref(),
            Some("2 (dev)")
        );
        assert_eq!(workspace_idx_label(Some("99"), &ws).as_deref(), Some("99"));
    }
}
