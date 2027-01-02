use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::glib;
use gtk::prelude::*;
use serde_json::{Map, json};

use crate::state::{AppState, SystemSnapshot, WindowEntry, WorkspaceEntry, clean_text, valid_id};
use crate::ui;
use crate::views::{AppCtx, View};

fn window_icon_name(app_id: &str, title: &str) -> String {
    let raw = app_id.trim();
    if let Some(display) = gdk::Display::default() {
        let theme = gtk::IconTheme::for_display(&display);
        if !raw.is_empty() {
            let tail = raw.rsplit('.').next().unwrap_or(raw);
            for cand in [raw, &raw.to_lowercase(), tail, &tail.to_lowercase()] {
                if !cand.is_empty() {
                    let sym = format!("{cand}-symbolic");
                    if theme.has_icon(&sym) {
                        return sym;
                    }
                }
            }
        }
    }
    let hay = format!("{} {}", raw, title).to_lowercase();
    let rules: [(&[&str], &str); 8] = [
        (&["alacritty", "kitty", "foot", "wezterm", "ghostty", "konsole", "tilix", "xterm"], "utilities-terminal-symbolic"),
        (&["chrome", "chromium", "firefox", "zen", "brave", "vivaldi", "edge", "qutebrowser", "epiphany"], "web-browser-symbolic"),
        (&["code", "codium", "zed", "neovide", "nvim", "vim", "emacs", "jetbrains", "cursor", "antigravity"], "applications-development-symbolic"),
        (&["obsidian", "logseq", "notion", "typora", "zotero", "evince", "okular", "zathura", "libreoffice"], "document-edit-symbolic"),
        (&["nautilus", "thunar", "dolphin", "nemo", "pcmanfm", "yazi", "files"], "system-file-manager-symbolic"),
        (&["telegram", "discord", "slack", "wechat", "weixin", "qq", "signal", "element"], "user-available-symbolic"),
        (&["mpv", "vlc", "spotify", "celluloid", "obs", "kdenlive", "gimp", "blender", "music"], "multimedia-player-symbolic"),
        (&["pavucontrol", "nm-", "blueman", "noctalia", "settings", "control"], "preferences-system-symbolic"),
    ];
    for (needles, icon) in rules {
        if needles.iter().any(|n| hay.contains(n)) {
            return icon.to_string();
        }
    }
    "focus-windows-symbolic".to_string()
}

/// Map niri global workspace IDs to human 1-based workspace indices.
pub fn workspace_idx_label(
    ws_id: Option<&str>,
    workspaces: &[WorkspaceEntry],
) -> Option<String> {
    let id = ws_id?;
    if let Some(ws) = workspaces.iter().find(|w| w.id == id) {
        if let Some(name) = ws.name.as_deref().filter(|s| !s.is_empty()) {
            return Some(format!("{} ({})", ws.idx, name));
        }
        return Some(ws.idx.to_string());
    }
    Some(id.to_string())
}

struct WindowRowWidgets {
    widget: gtk::Box,
    focus: gtk::Button,
    icon: gtk::Image,
    remove: gtk::Button,
    title: gtk::Label,
    subtitle: gtk::Label,
    data: RefCell<WindowEntry>,
}

pub struct WindowsView {
    ctx: Rc<AppCtx>,
    widget: gtk::Box,
    shown: Cell<bool>,
    current: RefCell<SystemSnapshot>,
    pending_id: RefCell<Option<String>>,
    reduced_motion: Cell<bool>,
    stagger_pending: Cell<bool>,
    stagger_timer: RefCell<Option<glib::SourceId>>,
    signature: RefCell<String>,
    ws_signature: RefCell<String>,
    ordered: RefCell<Vec<String>>,
    rows: RefCell<HashMap<String, WindowRowWidgets>>,
    query: RefCell<String>,
    count_label: gtk::Label,
    refresh_btn: gtk::Button,
    search: gtk::SearchEntry,
    ws_row: gtk::Box,
    error_label: gtk::Label,
    confirm_rev: gtk::Revealer,
    confirm_name: gtk::Label,
    close_btn: gtk::Button,
    list: gtk::Box,
    empty: gtk::Box,
    empty_title: gtk::Label,
    empty_text: gtk::Label,
}

impl WindowsView {
    pub fn new(ctx: Rc<AppCtx>) -> Rc<Self> {
        let root = ui::vbox(10, &[]);
        root.set_vexpand(true);
        root.set_hexpand(true);

        let header = ui::hbox(8, &["page-header", "scroll-gutter"]);
        let title = ui::label("窗口", &["page-title"]);
        title.set_hexpand(true);
        let count_label = ui::label("0", &["status"]);
        let refresh_btn = ui::icon_button("refresh", "刷新", &[]);
        header.append(&title);
        header.append(&count_label);
        header.append(&refresh_btn);
        root.append(&header);

        let page = ui::vbox(10, &["scroll-gutter"]);
        let search = gtk::SearchEntry::builder()
            .hexpand(true)
            .placeholder_text("搜索应用或窗口")
            .build();
        search.add_css_class("field-muted");
        let search_group = ui::vbox(0, &["mac-group", "search-group", "rise", "rise-0"]);
        let search_row = ui::hbox(0, &["mac-row", "search-row"]);
        search_row.append(&search);
        search_group.append(&search_row);
        page.append(&search_group);

        // Niri control card with dynamic workspace pills driven by real niri `idx`.
        let niri_card = ui::card(&["niri-control-card", "rise", "rise-1"]);
        niri_card.set_spacing(8);
        niri_card.append(&ui::label("工作区与平铺调度", &["section-title"]));
        let ws_row = ui::hbox(5, &[]);
        ws_row.set_homogeneous(true);
        niri_card.append(&ws_row);

        let action_row = ui::hbox(6, &[]);
        action_row.set_homogeneous(true);
        let btn_fs = ui::button("全屏切换", None, &["dev-pill"]);
        btn_fs.set_tooltip_text(Some("切换当前窗口全屏 (niri fullscreen)"));
        let btn_center = ui::button("窗口居中", None, &["dev-pill"]);
        btn_center.set_tooltip_text(Some("将当前列居中显示 (niri center-column)"));
        action_row.append(&btn_fs);
        action_row.append(&btn_center);
        niri_card.append(&action_row);
        page.append(&niri_card);

        let error_label = ui::paragraph("", &["warning"]);
        ui::set_visible(&error_label, false);
        page.append(&error_label);

        let confirm_rev = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ui::duration::REVEAL)
            .build();
        let confirm_card = ui::card(&["window-card"]);
        confirm_card.append(&ui::label("关闭这个窗口？", &["section-title"]));
        let confirm_name = ui::paragraph("", &[]);
        confirm_card.append(&confirm_name);
        confirm_card.append(&ui::paragraph(
            "未保存内容可能丢失，应用也可能先要求保存。此操作不会强杀进程。",
            &["muted"],
        ));
        let confirm_btns = ui::hbox(8, &[]);
        let cancel_btn = ui::button("取消", None, &[]);
        cancel_btn.set_hexpand(true);
        let close_btn = ui::button("关闭窗口", Some("x"), &["danger"]);
        close_btn.set_hexpand(true);
        close_btn.set_tooltip_text(Some("确认关闭所选窗口"));
        confirm_btns.append(&cancel_btn);
        confirm_btns.append(&close_btn);
        confirm_card.append(&confirm_btns);
        confirm_rev.set_child(Some(&confirm_card));
        page.append(&confirm_rev);

        let content = ui::vbox(0, &["mac-group", "rise", "rise-2"]);
        content.set_overflow(gtk::Overflow::Hidden);
        let list = ui::vbox(0, &[]);
        content.append(&list);

        let empty = ui::vbox(6, &["empty-state"]);
        let empty_icon = ui::icon("view-grid-symbolic", 28);
        empty_icon.set_halign(gtk::Align::Center);
        let empty_title = ui::label("正在获取窗口", &["section-title"]);
        empty_title.set_xalign(0.5);
        let empty_text = ui::paragraph("窗口列表会在状态更新后显示。", &["muted"]);
        empty_text.set_xalign(0.5);
        empty.append(&empty_icon);
        empty.append(&empty_title);
        empty.append(&empty_text);
        content.append(&empty);
        page.append(&content);
        root.append(&ui::scrolled(&page));

        let view = Rc::new(Self {
            ctx,
            widget: root,
            shown: Cell::new(false),
            current: RefCell::new(SystemSnapshot::default()),
            pending_id: RefCell::new(None),
            reduced_motion: Cell::new(false),
            stagger_pending: Cell::new(false),
            stagger_timer: RefCell::new(None),
            signature: RefCell::new(String::new()),
            ws_signature: RefCell::new(String::new()),
            ordered: RefCell::new(Vec::new()),
            rows: RefCell::new(HashMap::new()),
            query: RefCell::new(String::new()),
            count_label,
            refresh_btn,
            search,
            ws_row,
            error_label,
            confirm_rev,
            confirm_name,
            close_btn,
            list,
            empty,
            empty_title,
            empty_text,
        });

        {
            let v = Rc::clone(&view);
            view.refresh_btn.connect_clicked(move |_| {
                if v.shown.get() {
                    v.ctx.send_empty("refresh");
                }
            });
        }
        {
            let v = Rc::clone(&view);
            btn_fs.connect_clicked(move |_| {
                let mut m = Map::new();
                m.insert("kind".into(), json!("fullscreen-window"));
                v.ctx.send("niri-action", m);
            });
        }
        {
            let v = Rc::clone(&view);
            btn_center.connect_clicked(move |_| {
                let mut m = Map::new();
                m.insert("kind".into(), json!("center-column"));
                v.ctx.send("niri-action", m);
            });
        }
        {
            let v = Rc::clone(&view);
            cancel_btn.connect_clicked(move |_| v.cancel_close());
        }
        {
            let v = Rc::clone(&view);
            view.close_btn.connect_clicked(move |_| {
                let Some(id) = v.pending_id.borrow().clone() else {
                    return;
                };
                if !v.shown.get()
                    || !v.rows.borrow().contains_key(&id)
                    || v.current.borrow().windows_error.is_some()
                {
                    return;
                }
                v.cancel_close();
                let mut map = Map::new();
                map.insert("id".into(), json!(id));
                v.ctx.send("window-close", map);
            });
        }
        {
            let v = Rc::clone(&view);
            view.search.connect_search_changed(move |s| {
                *v.query.borrow_mut() = s.text().trim().to_lowercase();
                v.apply_filter();
            });
        }

        view
    }

    fn cancel_close(&self) {
        *self.pending_id.borrow_mut() = None;
        self.confirm_rev.set_reveal_child(false);
        ui::set_sensitive(&self.close_btn, false);
    }

    fn open_close(&self, id: &str) {
        if !self.shown.get()
            || !self.rows.borrow().contains_key(id)
            || self.current.borrow().windows_error.is_some()
        {
            return;
        }
        if !self.ctx.state().config.confirm_window_close {
            let mut map = Map::new();
            map.insert("id".into(), json!(id));
            self.ctx.send("window-close", map);
            return;
        }
        let name = self
            .rows
            .borrow()
            .get(id)
            .map(|r| {
                let d = r.data.borrow();
                if !d.title.is_empty() {
                    d.title.clone()
                } else if !d.app_id.is_empty() {
                    d.app_id.clone()
                } else {
                    "未命名窗口".to_string()
                }
            })
            .unwrap_or_else(|| "未命名窗口".to_string());
        *self.pending_id.borrow_mut() = Some(id.to_string());
        ui::set_label(&self.confirm_name, &name);
        self.confirm_rev.set_reveal_child(true);
        ui::set_sensitive(&self.close_btn, true);
    }

    fn rebuild_workspaces(self: &Rc<Self>, workspaces: &[WorkspaceEntry]) {
        let items: Vec<WorkspaceEntry> = if workspaces.is_empty() {
            // Fallback pills before first niri snapshot lands.
            (1..=4)
                .map(|idx| WorkspaceEntry {
                    id: String::new(),
                    idx,
                    name: None,
                    output: None,
                    is_active: false,
                    is_focused: false,
                })
                .collect()
        } else {
            workspaces.to_vec()
        };
        let sig: String = items
            .iter()
            .map(|w| format!("{}:{}:{}", w.id, w.idx, w.is_active as u8))
            .collect::<Vec<_>>()
            .join("|");
        if sig == *self.ws_signature.borrow() {
            return;
        }
        *self.ws_signature.borrow_mut() = sig;
        ui::clear_box(&self.ws_row);
        for ws in items {
            let label = ws.idx.to_string();
            let mut classes = vec!["dev-pill", "ws-pill"];
            if ws.is_active || ws.is_focused {
                classes.push("selected");
            }
            let btn = ui::button(&label, None, &classes);
            let tip = match ws.name.as_deref().filter(|s| !s.is_empty()) {
                Some(n) => format!("切换到工作区 {} ({n})", ws.idx),
                None => format!("切换到工作区 {}", ws.idx),
            };
            btn.set_tooltip_text(Some(&tip));
            let v = Rc::clone(self);
            let idx = ws.idx;
            btn.connect_clicked(move |_| {
                let mut m = Map::new();
                m.insert("kind".into(), json!("focus-workspace"));
                m.insert("idx".into(), json!(idx));
                v.ctx.send("niri-action", m);
            });
            self.ws_row.append(&btn);
        }
    }

    fn make_row(self: &Rc<Self>, data: WindowEntry) -> WindowRowWidgets {
        let row = ui::hbox(8, &["mac-row", "window-row"]);
        let focus = ui::button("", None, &[]);
        focus.add_css_class("window-focus");
        focus.set_hexpand(true);
        let inner = ui::hbox(10, &[]);
        let badge = ui::hbox(0, &["window-icon-badge"]);
        badge.set_size_request(30, 30);
        badge.set_valign(gtk::Align::Center);
        badge.set_hexpand(false);
        let icon = ui::icon(&window_icon_name(&data.app_id, &data.title), 16);
        icon.set_hexpand(true);
        icon.set_halign(gtk::Align::Center);
        icon.set_valign(gtk::Align::Center);
        badge.append(&icon);
        inner.append(&badge);
        let text = ui::vbox(3, &[]);
        text.set_hexpand(true);
        let title = ui::label("", &[]);
        let subtitle = ui::label("", &["muted"]);
        text.append(&title);
        text.append(&subtitle);
        inner.append(&text);
        focus.set_child(Some(&inner));
        let remove = ui::icon_button("x", "关闭此窗口", &["danger"]);
        row.append(&focus);
        row.append(&remove);

        let id = data.id.clone();
        {
            let v = Rc::clone(self);
            let id_f = id.clone();
            focus.connect_clicked(move |_| {
                if v.shown.get()
                    && v.rows.borrow().contains_key(&id_f)
                    && v.current.borrow().windows_error.is_none()
                {
                    let mut m = Map::new();
                    m.insert("id".into(), json!(id_f));
                    v.ctx.send("window-focus", m);
                }
            });
        }
        {
            let v = Rc::clone(self);
            remove.connect_clicked(move |_| v.open_close(&id));
        }

        WindowRowWidgets {
            widget: row,
            focus,
            icon,
            remove,
            title,
            subtitle,
            data: RefCell::new(data),
        }
    }

    fn update_row(&self, row: &WindowRowWidgets, data: &WindowEntry, workspaces: &[WorkspaceEntry]) {
        *row.data.borrow_mut() = data.clone();
        let resolved = window_icon_name(&data.app_id, &data.title);
        if row.icon.icon_name().as_deref() != Some(resolved.as_str()) {
            row.icon.set_icon_name(Some(&resolved));
        }
        let disp_title = if !data.title.is_empty() {
            data.title.as_str()
        } else if !data.app_id.is_empty() {
            data.app_id.as_str()
        } else {
            "未命名窗口"
        };
        ui::set_label(&row.title, disp_title);
        let ws_part = workspace_idx_label(data.workspace_id.as_deref(), workspaces)
            .map(|label| format!(" · 工作区 {label}"))
            .unwrap_or_default();
        let app = if data.app_id.is_empty() { "未知应用" } else { data.app_id.as_str() };
        let focused = if data.focused { " · 当前" } else { "" };
        ui::set_label(&row.subtitle, &format!("{app}{ws_part}{focused}"));
        row.focus
            .set_tooltip_text(Some(&format!("{disp_title}\n点击回到此窗口")));
        ui::set_class(&row.widget, "selected", data.focused);
        let can_act = self.shown.get() && self.current.borrow().windows_error.is_none();
        ui::set_sensitive(&row.focus, can_act);
        ui::set_sensitive(&row.remove, can_act);
    }

    fn apply_filter(&self) {
        let q = self.query.borrow().clone();
        let ordered = self.ordered.borrow();
        let rows = self.rows.borrow();
        let mut visible_count = 0usize;
        for id in ordered.iter() {
            let Some(row) = rows.get(id) else {
                continue;
            };
            let d = row.data.borrow();
            let matches = q.is_empty()
                || d.title.to_lowercase().contains(&q)
                || d.app_id.to_lowercase().contains(&q);
            ui::set_visible(&row.widget, matches);
            if matches {
                visible_count += 1;
            }
        }
        // Apply hairline separators in *display* order (fixes Map insertion-order bug).
        let mut first_visible = true;
        for id in ordered.iter() {
            if let Some(row) = rows.get(id) {
                if row.widget.is_visible() {
                    ui::set_class(&row.widget, "mac-sep", !first_visible);
                    first_visible = false;
                } else {
                    ui::set_class(&row.widget, "mac-sep", false);
                }
            }
        }
        let total = ordered.len();
        let count_text = if !q.is_empty() {
            format!("{visible_count} / {total}")
        } else {
            format!("{total} 个")
        };
        ui::set_label(&self.count_label, &count_text);
        ui::set_visible(&self.empty, visible_count == 0);
        let cur = self.current.borrow();
        ui::set_label(
            &self.empty_title,
            if cur.loading && total == 0 {
                "正在获取窗口"
            } else if !q.is_empty() {
                "没有匹配的窗口"
            } else {
                "没有打开的窗口"
            },
        );
        ui::set_label(
            &self.empty_text,
            if cur.windows_error.is_some() {
                "查询未完成，可点击右上角重新获取。"
            } else if !q.is_empty() {
                "试试应用名称，或清空搜索。"
            } else if cur.loading {
                "窗口列表会在状态更新后显示。"
            } else {
                "打开应用后，它会出现在这里。"
            },
        );
    }

    fn stagger_rows(self: &Rc<Self>) -> usize {
        if self.reduced_motion.get() {
            return 0;
        }
        if let Some(id) = self.stagger_timer.borrow_mut().take() {
            id.remove();
        }
        let mut targets = Vec::new();
        let ordered = self.ordered.borrow();
        let rows = self.rows.borrow();
        for (idx, id) in ordered.iter().enumerate() {
            if let Some(rw) = rows.get(id) {
                rw.widget.remove_css_class("row-in");
                for n in 0..8 {
                    rw.widget.remove_css_class(&format!("row-in-{n}"));
                }
                rw.widget.add_css_class("row-in");
                rw.widget.add_css_class(&format!("row-in-{}", idx.min(7)));
                targets.push(rw.widget.clone());
            }
        }
        let count = targets.len();
        if count > 0 {
            let v = Rc::clone(self);
            *self.stagger_timer.borrow_mut() = Some(glib::timeout_add_local_once(
                Duration::from_millis(380),
                move || {
                    v.stagger_timer.borrow_mut().take();
                    for w in targets {
                        w.remove_css_class("row-in");
                    }
                },
            ));
        }
        count
    }
}

impl View for Rc<WindowsView> {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn update(&self, state: &AppState) {
        self.reduced_motion
            .set(state.preferences.reduced_motion || state.config.reduced_motion);
        *self.current.borrow_mut() = state.system.clone();

        let mut seen = HashSet::new();
        let data: Vec<WindowEntry> = state
            .system
            .windows
            .iter()
            .filter(|w| valid_id(&w.id) && seen.insert(w.id.clone()))
            .map(|w| WindowEntry {
                id: w.id.clone(),
                title: clean_text(&w.title, 240),
                app_id: clean_text(&w.app_id, 160),
                workspace_id: w.workspace_id.as_deref().filter(|id| valid_id(id)).map(str::to_string),
                focused: w.focused,
            })
            .collect();

        let next_sig = data
            .iter()
            .map(|w| w.id.as_str())
            .collect::<Vec<_>>()
            .join(",");
        if next_sig != *self.signature.borrow() {
            let mut rows = self.rows.borrow_mut();
            let stale: Vec<String> = rows
                .keys()
                .filter(|id| !seen.contains(*id))
                .cloned()
                .collect();
            for id in stale {
                if let Some(rw) = rows.remove(&id) {
                    self.list.remove(&rw.widget);
                }
            }
            let mut prev: Option<gtk::Widget> = None;
            for item in &data {
                let rw = rows
                    .entry(item.id.clone())
                    .or_insert_with(|| {
                        let created = self.make_row(item.clone());
                        self.list.append(&created.widget);
                        created
                    });
                self.list.reorder_child_after(&rw.widget, prev.as_ref());
                prev = Some(rw.widget.clone().upcast());
            }
            *self.ordered.borrow_mut() = data.iter().map(|w| w.id.clone()).collect();
            *self.signature.borrow_mut() = next_sig;
        }
        {
            let rows = self.rows.borrow();
            for item in &data {
                if let Some(rw) = rows.get(&item.id) {
                    self.update_row(rw, item, &state.system.workspaces);
                }
            }
        }
        if let Some(pending) = self.pending_id.borrow().clone() {
            let exists = self.rows.borrow().contains_key(&pending);
            if !exists || state.system.windows_error.is_some() || !state.config.confirm_window_close {
                self.cancel_close();
            } else if let Some(rw) = self.rows.borrow().get(&pending) {
                let d = rw.data.borrow();
                let name = if !d.title.is_empty() {
                    &d.title
                } else if !d.app_id.is_empty() {
                    &d.app_id
                } else {
                    "未命名窗口"
                };
                ui::set_label(&self.confirm_name, name);
            }
        }
        let err = state
            .system
            .windows_error
            .as_deref()
            .map(|s| clean_text(s, 300))
            .unwrap_or_default();
        ui::set_label(&self.error_label, &err);
        ui::set_visible(&self.error_label, !err.is_empty());
        ui::set_sensitive(&self.refresh_btn, self.shown.get());
        ui::set_sensitive(
            &self.close_btn,
            self.shown.get() && self.pending_id.borrow().is_some() && err.is_empty(),
        );
        self.confirm_rev.set_transition_duration(ui::motion_ms(
            self.reduced_motion.get(),
            "reveal",
        ));
        self.rebuild_workspaces(&state.system.workspaces);
        self.apply_filter();
        if self.stagger_pending.get() && self.shown.get() && self.stagger_rows() > 0 {
            self.stagger_pending.set(false);
        }
    }

    fn on_show(&self) {
        self.shown.set(true);
        self.stagger_pending.set(true);
        let cur = self.current.borrow();
        for rw in self.rows.borrow().values() {
            let data = rw.data.borrow().clone();
            self.update_row(rw, &data, &cur.workspaces);
        }
        ui::set_sensitive(&self.refresh_btn, true);
        self.ctx.send_empty("refresh");
    }

    fn on_hide(&self) {
        self.shown.set(false);
        self.cancel_close();
        let cur = self.current.borrow();
        for rw in self.rows.borrow().values() {
            let data = rw.data.borrow().clone();
            self.update_row(rw, &data, &cur.workspaces);
        }
    }

    fn handle_escape(&self) -> bool {
        if self.pending_id.borrow().is_some() {
            self.cancel_close();
            return true;
        }
        if !self.search.text().is_empty() {
            self.search.set_text("");
            self.query.borrow_mut().clear();
            self.apply_filter();
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workspace_label_maps_global_id_to_idx() {
        let ws = vec![
            WorkspaceEntry { id: "11".into(), idx: 1, name: None, output: Some("eDP-1".into()), is_active: false, is_focused: false },
            WorkspaceEntry { id: "8".into(), idx: 2, name: Some("dev".into()), output: Some("eDP-1".into()), is_active: true, is_focused: true },
        ];
        assert_eq!(workspace_idx_label(Some("8"), &ws).as_deref(), Some("2 (dev)"));
        assert_eq!(workspace_idx_label(Some("11"), &ws).as_deref(), Some("1"));
        assert_eq!(workspace_idx_label(Some("99"), &ws).as_deref(), Some("99"));
    }
}
