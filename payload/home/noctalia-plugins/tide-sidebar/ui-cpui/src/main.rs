mod bridge;
mod layer_host;
mod palette;
mod state;
mod transport;
mod views;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use cpui::{App, Color, Context, FontSet, Gradient, IconName, Offscreen, Spring, Ui};
use serde_json::{Map, Value, json};

use crate::bridge::{
    AsyncResult, Bridge, CHANNELS, InotifyWatcher, clipboard_clear_if_matches, clipboard_set,
};
use crate::layer_host::{HostControl, LayerConfig, SidebarHostApp, make_waker};
use crate::palette::{Palette, load_palette, user_config_dir};
use crate::state::{
    AppState, CalcSnapshot, ConfigSnapshot, ControlState, Feedback, NotesSnapshot, Preferences,
    StopwatchSnapshot, SystemSnapshot, TimerSnapshot,
};
use crate::views::home::HomeView;
use crate::views::hotspot::HotspotView;
use crate::views::notes::NotesView;
use crate::views::tools::ToolsView;
use crate::views::windows::WindowsView;
use crate::views::{HelperTag, ViewAction, bezier_ease};

const PAGE_NAMES: [&str; 5] = ["home", "notes", "tools", "hotspot", "windows"];
const RAIL_ITEM_H: f32 = 58.0;
const RAIL_ITEM_GAP: f32 = 6.0;

fn page_index(page: &str) -> usize {
    PAGE_NAMES.iter().position(|p| *p == page).unwrap_or(0)
}

fn normalize_page(page: &str) -> &'static str {
    match page {
        "home" => "home",
        "notes" => "notes",
        "tools" | "calculator" | "timer" => "tools",
        "hotspot" => "hotspot",
        "windows" => "windows",
        _ => "home",
    }
}

fn plugin_native_dir() -> PathBuf {
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("."));
    if let Some(native) = exe.parent().and_then(|p| p.parent())
        && native.join("style.css").is_file()
    {
        return native.to_path_buf();
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("native")
}

struct ToastState {
    message: String,
    is_error: bool,
    shown_at: Instant,
    until: Instant,
}

struct TideSidebarApp {
    bridge: Arc<Bridge>,
    waker: Arc<dyn Fn() + Send + Sync>,
    watcher: Option<InotifyWatcher>,
    state: AppState,
    pal: Palette,
    page: &'static str,
    page_slide_dir: f32,
    page_enter_at: Instant,
    visible: bool,
    applied_width: u32,
    reduced_motion: bool,
    toast: Option<ToastState>,
    helper_tags: HashMap<u64, HelperTag>,
    last_heartbeat: Instant,
    last_home_sample: Instant,
    geometry_due: Option<Instant>,
    home: HomeView,
    notes: NotesView,
    tools: ToolsView,
    hotspot: HotspotView,
    windows: WindowsView,
    pending_actions: Vec<ViewAction>,
    pending_visible: Option<bool>,
    pending_theme_reload: bool,
    pending_quit: bool,
}

impl TideSidebarApp {
    fn new(
        bridge: Arc<Bridge>,
        waker: Arc<dyn Fn() + Send + Sync>,
        watcher: Option<InotifyWatcher>,
        pal: Palette,
    ) -> Self {
        Self {
            bridge,
            waker,
            watcher,
            state: AppState::default(),
            pal,
            page: "home",
            page_slide_dir: 1.0,
            page_enter_at: Instant::now(),
            visible: false,
            applied_width: 450,
            reduced_motion: false,
            toast: None,
            helper_tags: HashMap::new(),
            last_heartbeat: Instant::now(),
            last_home_sample: Instant::now(),
            geometry_due: None,
            home: HomeView::new(),
            notes: NotesView::new(),
            tools: ToolsView::new(),
            hotspot: HotspotView::new(),
            windows: WindowsView::new(),
            pending_actions: Vec::new(),
            pending_visible: None,
            pending_theme_reload: false,
            pending_quit: false,
        }
    }

    fn show_toast(&mut self, msg: String, is_error: bool) {
        if msg.is_empty() {
            return;
        }
        let now = Instant::now();
        let stay = if is_error { 6000 } else { 3600 };
        self.toast = Some(ToastState {
            message: msg,
            is_error,
            shown_at: now,
            until: now + Duration::from_millis(stay),
        });
    }

    fn send_visibility(&self, open: bool) {
        let mut m = Map::new();
        m.insert("open".into(), json!(open));
        m.insert("tab".into(), json!(self.page));
        self.bridge.send("visibility", m);
    }

    fn select_page(&mut self, raw: &str, save: bool) {
        let next = normalize_page(raw);
        if next != self.page {
            let old_idx = page_index(self.page);
            let new_idx = page_index(next);
            self.page_slide_dir = if new_idx >= old_idx { 1.0 } else { -1.0 };

            match self.page {
                "notes" => {
                    let mut a = Vec::new();
                    self.notes.on_hide(&mut a);
                    self.pending_actions.extend(a);
                }
                "hotspot" => {
                    let mut a = Vec::new();
                    self.hotspot.on_hide(&mut a);
                    self.pending_actions.extend(a);
                }
                "windows" => self.windows.on_hide(),
                _ => {}
            }
            self.page = next;
            self.page_enter_at = Instant::now();
            match next {
                "home" => {
                    self.home.on_show(&self.waker);
                    self.last_home_sample = Instant::now();
                }
                "notes" => self.notes.on_show(),
                "tools" => self.tools.on_show(),
                "hotspot" => {
                    self.hotspot.on_show();
                    if self.visible {
                        self.bridge.send_empty("refresh");
                    }
                }
                "windows" => {
                    self.windows.on_show();
                    if self.visible {
                        self.bridge.send_empty("refresh");
                    }
                }
                _ => {}
            }
            if self.visible {
                self.send_visibility(true);
                self.geometry_due = Some(Instant::now() + Duration::from_millis(560));
            }
        }
        if save {
            let mut m = Map::new();
            m.insert("tab".into(), json!(self.page));
            m.insert(
                "reducedMotion".into(),
                json!(self.state.preferences.reduced_motion),
            );
            self.bridge.send("preferences", m);
        }
    }

    fn apply_control(&mut self, ctrl: ControlState) {
        if ctrl.serial <= self.bridge.last_control() {
            return;
        }
        self.bridge.set_last_control(ctrl.serial);
        if ctrl.quit {
            self.pending_quit = true;
            return;
        }
        self.reduced_motion = ctrl.reduced_motion || self.state.config.reduced_motion;
        if !ctrl.page.is_empty() {
            self.select_page(&ctrl.page, false);
        }
        self.pending_visible = Some(ctrl.visible);
        self.visible = ctrl.visible;
        self.send_visibility(ctrl.visible);
    }

    fn read_channel(&mut self, name: &str) -> bool {
        let Some(packet) = self.bridge.read_channel_file(name) else {
            return false;
        };
        let inst = packet.get("instance").and_then(Value::as_str).unwrap_or("");
        if inst != self.bridge.instance {
            if name == "control" && !self.bridge.check_only {
                self.pending_quit = true;
            }
            return false;
        }
        let data = packet.get("data").cloned().unwrap_or(Value::Null);
        match name {
            "control" => {
                if let Ok(ctrl) = serde_json::from_value::<ControlState>(data) {
                    self.apply_control(ctrl);
                    return true;
                }
            }
            "feedback" => {
                if let Ok(fb) = serde_json::from_value::<Feedback>(data) {
                    if !fb.message.is_empty() && self.visible {
                        self.show_toast(fb.message.clone(), !fb.ok);
                    }
                    self.state.feedback = Some(fb);
                    return true;
                }
            }
            "notes" => {
                if let Ok(v) = serde_json::from_value::<NotesSnapshot>(data) {
                    self.state.notes = v;
                    self.notes.sync_state(&self.state);
                    return true;
                }
            }
            "timer" => {
                if let Ok(v) = serde_json::from_value::<TimerSnapshot>(data) {
                    self.state.timer = v;
                    return true;
                }
            }
            "stopwatch" => {
                if let Ok(v) = serde_json::from_value::<StopwatchSnapshot>(data) {
                    self.state.stopwatch = v;
                    return true;
                }
            }
            "system" => {
                if let Ok(v) = serde_json::from_value::<SystemSnapshot>(data) {
                    self.state.system = v;
                    self.hotspot.sync_state(&self.state);
                    return true;
                }
            }
            "calc" => {
                if let Ok(v) = serde_json::from_value::<CalcSnapshot>(data) {
                    self.state.calc = v;
                    self.tools.sync_state(&self.state);
                    return true;
                }
            }
            "preferences" => {
                if let Ok(v) = serde_json::from_value::<Preferences>(data) {
                    self.state.preferences = v;
                    self.reduced_motion =
                        self.state.preferences.reduced_motion || self.state.config.reduced_motion;
                    return true;
                }
            }
            "config" => {
                if let Ok(v) = serde_json::from_value::<ConfigSnapshot>(data) {
                    self.state.config = v;
                    self.applied_width = self.state.config.panel_width.clamp(440, 640) as u32;
                    self.reduced_motion =
                        self.state.preferences.reduced_motion || self.state.config.reduced_motion;
                    self.tools.sync_config(&self.state);
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    fn drain_view_actions(&mut self) {
        let actions = std::mem::take(&mut self.pending_actions);
        for action in actions {
            match action {
                ViewAction::Send { action, values } => {
                    self.bridge.send(&action, values);
                }
                ViewAction::Helper {
                    args,
                    timeout_ms,
                    tag,
                } => {
                    let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
                    if let Some(id) = self.bridge.run_helper(&arg_refs, timeout_ms) {
                        self.helper_tags.insert(id, tag);
                    }
                }
                ViewAction::Toast { message, is_error } => {
                    self.show_toast(message, is_error);
                }
                ViewAction::Copy(text) => {
                    let _ = clipboard_set(&text);
                }
                ViewAction::ClearClipboardIfMatches(expected) => {
                    clipboard_clear_if_matches(&expected);
                }
                ViewAction::SwitchPage(p) => {
                    self.select_page(&p, true);
                }
                ViewAction::RequestHide => {
                    self.pending_visible = Some(false);
                }
            }
        }
    }

    fn compute_next_wake(&self, is_visible: bool) -> Option<Duration> {
        let now = Instant::now();
        let hb_left = Duration::from_secs(4).saturating_sub(self.last_heartbeat.elapsed());
        let mut best = hb_left;
        if !is_visible {
            return Some(best);
        }
        if self.page == "home" {
            let interval = self.home.next_wake(self.state.config.refresh_seconds);
            let left = interval.saturating_sub(now.saturating_duration_since(self.last_home_sample).min(interval));
            best = best.min(left.min(Duration::from_secs(1)));
        }
        if let Some(d) = self.notes.next_wake() {
            best = best.min(d);
        }
        if let Some(d) = self.tools.next_wake(&self.state) {
            best = best.min(d);
        }
        if let Some(d) = self.hotspot.next_wake() {
            best = best.min(d);
        }
        if let Some(t) = &self.toast {
            best = best.min(t.until.saturating_duration_since(now));
        }
        if let Some(g) = self.geometry_due {
            best = best.min(g.saturating_duration_since(now));
        }
        Some(best.max(Duration::from_millis(7)))
    }
}

impl App for TideSidebarApp {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        let pal = self.pal.clone();
        let nav_items: [(&str, &str, IconName); 5] = [
            ("home", "首页", IconName::Home),
            ("notes", "便签", IconName::FileText),
            ("tools", "工具", IconName::AlarmClock),
            ("hotspot", "热点", IconName::Wifi),
            ("windows", "窗口", IconName::Layers),
        ];

        let mut actions = Vec::new();
        let mut next_page: Option<&str> = None;

        // Dual-spring liquid rail indicator: the pill glides with the page, while the inner
        // left accent bar stretches inside the pill bounds between a fast and slower spring.
        let target_idx = page_index(self.page) as f32;
        let (rail_pos, bar_lead, bar_lag) = if self.reduced_motion {
            (target_idx, target_idx, target_idx)
        } else {
            (
                ui.spring_with(
                    "rail-pill",
                    target_idx,
                    Spring::default().frequency(3.8).damping(0.85),
                ),
                ui.spring_with(
                    "rail-bar-lead",
                    target_idx,
                    Spring::default().frequency(5.2).damping(0.84),
                ),
                ui.spring_with(
                    "rail-bar-lag",
                    target_idx,
                    Spring::default().frequency(3.0).damping(0.86),
                ),
            )
        };
        let step_y = RAIL_ITEM_H + RAIL_ITEM_GAP;
        let indicator_y = 12.0 + rail_pos * step_y;
        let rest_bar_h = 22.0;
        let stretch = (bar_lead - bar_lag).abs() * step_y * 0.42;
        let bar_h = (rest_bar_h + stretch).clamp(rest_bar_h, RAIL_ITEM_H - 16.0);
        let bar_y = indicator_y + (RAIL_ITEM_H - bar_h) * 0.5;

        // Full-width frosted glass shell matching native/style.css:
        // 24px corners, 0.72 glass base for niri xray blur, top sheen -> vignette,
        // crisp 1px border + 1px inner top highlight. Zero external blur-halo gutter.
        let shell_grad = Gradient::linear(180.0, pal.sheen, pal.vignette)
            .via(Color::hex(0).alpha(0.0))
            .via_at(0.28);

        ui.row()
            .fill()
            .bg(pal.glass)
            .bg_gradient(shell_grad)
            .rounded(24)
            .border(1, pal.border)
            .border_t(1, pal.highlight)
            .overflow_hidden()
            .px(10)
            .py(10)
            .gap(10)
            .children(|ui| {
                // Transparent floating 64px Navigation Rail directly on the blurred glass
                ui.column()
                    .w(60)
                    .h_fill()
                    .py(12)
                    .gap(RAIL_ITEM_GAP as i32)
                    .items_center()
                    .children(|ui| {
                        // Sliding active pill + liquid-stretching left accent bar positioned behind icons
                        ui.row()
                            .absolute()
                            .left(0)
                            .top(indicator_y.round() as i32)
                            .w(60)
                            .h(RAIL_ITEM_H as i32)
                            .bg(pal.accent_soft)
                            .rounded(12)
                            .border(1, pal.accent_line.alpha(0.28));
                        ui.row()
                            .absolute()
                            .left(2)
                            .top(bar_y.round() as i32)
                            .w(3)
                            .h(bar_h.round() as i32)
                            .bg(pal.accent)
                            .rounded(2);

                        for (id, label, icon) in nav_items {
                            let selected = self.page == id;
                            let hover_bg = pal.row_hover;
                            ui.key(id, |ui| {
                                let (_, resp) = ui
                                    .column()
                                    .w(60)
                                    .h(RAIL_ITEM_H as i32)
                                    .center()
                                    .gap(4)
                                    .rounded(12)
                                    .when(!selected, |c| c.hover(move |s| s.bg(hover_bg)))
                                    .children_with_response(|ui| {
                                        ui.icon(icon).size(20).text_color(if selected {
                                            pal.accent
                                        } else {
                                            pal.fg
                                        });
                                        ui.text(label)
                                            .text_size(10)
                                            .text_color(if selected {
                                                pal.accent
                                            } else {
                                                pal.fg_dim
                                            });
                                    });
                                if resp.clicked() {
                                    next_page = Some(id);
                                }
                            });
                        }
                        ui.spacer();
                        let hover_bg = pal.row_hover;
                        let (_, close_resp) = ui
                            .row()
                            .size(36, 36)
                            .center()
                            .rounded(10)
                            .hover(move |s| s.bg(hover_bg))
                            .children_with_response(|ui| {
                                ui.icon(IconName::ChevronLeft)
                                    .size(18)
                                    .text_color(pal.fg_dim);
                            });
                        if close_resp.clicked() {
                            actions.push(ViewAction::RequestHide);
                        }
                    });

                // Main Content Column with floating Toast overlay
                ui.column().fill().children(|ui| {
                    let slide_dir = self.page_slide_dir;
                    if self.page == "notes" {
                        // Notes manages its own pinned header/toolbar/footer and internal textarea scroll.
                        ui.column().fill().pr(2).children(|ui| {
                            self.notes.ui(
                                ui,
                                &pal,
                                &self.state,
                                slide_dir,
                                self.reduced_motion,
                                &mut actions,
                            );
                        });
                    } else {
                        ui.scroll().fill().children(|ui| {
                            ui.column()
                                .w_fill()
                                .gap(12)
                                .pr(2)
                                .pb(12)
                                .children(|ui| match self.page {
                                    "home" => self.home.ui(
                                        ui,
                                        &pal,
                                        &self.state,
                                        slide_dir,
                                        self.reduced_motion,
                                        &mut actions,
                                    ),
                                    "tools" => self.tools.ui(
                                        ui,
                                        &pal,
                                        &self.state,
                                        slide_dir,
                                        self.reduced_motion,
                                        &mut actions,
                                    ),
                                    "hotspot" => self.hotspot.ui(
                                        ui,
                                        &pal,
                                        &self.state,
                                        slide_dir,
                                        self.reduced_motion,
                                        &mut actions,
                                    ),
                                    "windows" => self.windows.ui(
                                        ui,
                                        &pal,
                                        &self.state,
                                        slide_dir,
                                        self.reduced_motion,
                                        &mut actions,
                                    ),
                                    _ => {}
                                });
                        });
                    }

                    // Slide-up floating Toast overlay
                    if let Some(toast) = &self.toast {
                        let age_ms = toast.shown_at.elapsed().as_secs_f32() * 1000.0;
                        let left_ms = toast
                            .until
                            .saturating_duration_since(Instant::now())
                            .as_secs_f32()
                            * 1000.0;
                        let t_in = if self.reduced_motion {
                            1.0
                        } else {
                            bezier_ease(0.22, 1.0, 0.36, 1.0, (age_ms / 180.0).clamp(0.0, 1.0))
                        };
                        let t_out = if self.reduced_motion {
                            1.0
                        } else {
                            (left_ms / 180.0).clamp(0.0, 1.0)
                        };
                        let vis = t_in.min(t_out);
                        ui.row()
                            .absolute()
                            .left(10)
                            .right(10)
                            .bottom(16)
                            .px(14)
                            .py(10)
                            .offset(0.0, (1.0 - vis) * 16.0)
                            .opacity(vis)
                            .bg(if toast.is_error {
                                pal.danger_soft
                            } else {
                                pal.glass_card
                            })
                            .rounded(12)
                            .border(
                                1,
                                if toast.is_error {
                                    pal.danger
                                } else {
                                    pal.border_strong
                                },
                            )
                            .children(|ui| {
                                ui.text(&toast.message)
                                    .text_size(12)
                                    .text_color(if toast.is_error {
                                        pal.danger
                                    } else {
                                        pal.fg
                                    });
                            });
                        if age_ms < 200.0 || left_ms < 200.0 {
                            ui.request_repaint();
                        }
                    }
                });
            });

        let switched = if let Some(p) = next_page {
            let changed = normalize_page(p) != self.page;
            self.select_page(p, true);
            changed
        } else {
            false
        };
        self.pending_actions.extend(actions);
        self.drain_view_actions();

        if switched && !self.reduced_motion {
            ui.request_repaint();
        }
    }
}

impl SidebarHostApp for TideSidebarApp {
    fn on_init(&mut self) {
        let initial: Vec<String> = CHANNELS.iter().map(|s| (*s).to_string()).collect();
        for name in &initial {
            if name != "control" {
                self.read_channel(name);
            }
        }
        self.read_channel("control");
        self.bridge.send_empty("frontend-ready");
    }

    fn on_inotify(&mut self, ctrl: &mut HostControl) {
        let Some(watcher) = &self.watcher else {
            return;
        };
        let (dirty, pal_changed) = watcher.read_events();
        let mut need_render = false;
        for name in &dirty {
            if name != "control" && self.read_channel(name) {
                need_render = true;
            }
        }
        if dirty.iter().any(|n| n == "control") {
            let _ = self.read_channel("control");
            need_render = true;
        }
        if pal_changed || self.pending_theme_reload {
            self.pending_theme_reload = false;
            self.pal = load_palette(None);
            ctrl.want_theme = Some(self.pal.to_theme());
            need_render = true;
        }
        ctrl.want_width = Some(self.applied_width);
        ctrl.reduced_motion = self.reduced_motion;
        if let Some(vis) = self.pending_visible.take() {
            ctrl.want_visible = Some(vis);
        }
        if self.pending_quit {
            ctrl.quit = true;
        }
        ctrl.need_render |= need_render;
        ctrl.next_wake = self.compute_next_wake(ctrl.is_visible);
    }

    fn on_async_results(&mut self, ctrl: &mut HostControl) {
        if self.home.drain_sample() {
            ctrl.need_render = true;
        }
        let results = self.bridge.drain_results();
        if results.is_empty() {
            return;
        }
        for res in results {
            match res {
                AsyncResult::Helper { id, value } => {
                    if let Some(tag) = self.helper_tags.remove(&id) {
                        let mut actions = Vec::new();
                        self.hotspot
                            .handle_helper_result(tag, value, &self.state, &mut actions);
                        self.pending_actions.extend(actions);
                    }
                }
            }
        }
        self.drain_view_actions();
        ctrl.need_render = true;
    }

    fn on_tick(&mut self, ctrl: &mut HostControl) {
        let now = Instant::now();
        self.drain_view_actions();

        if let Some(vis) = self.pending_visible.take() {
            ctrl.want_visible = Some(vis);
        }
        if self.pending_quit {
            ctrl.quit = true;
            return;
        }

        if let Some(t) = &self.toast
            && now >= t.until
        {
            self.toast = None;
            ctrl.need_render = true;
        }

        if ctrl.is_visible {
            self.home.reap_children();
            if self.page == "home" {
                let sample_iv = self.home.sample_interval(self.state.config.refresh_seconds);
                if self.last_home_sample.elapsed() >= sample_iv {
                    self.home.spawn_sample(&self.waker);
                    self.last_home_sample = now;
                } else if self.home.tick_clock() {
                    ctrl.need_render = true;
                }
            }
            if self.page == "notes" {
                let mut a = Vec::new();
                self.notes.tick(&mut a);
                if !a.is_empty() {
                    self.pending_actions.extend(a);
                    self.drain_view_actions();
                    ctrl.need_render = true;
                }
            }
            if self.page == "tools"
                && (self.state.stopwatch.stopwatch.status == "running"
                    || self.state.timer.timer.status == "running")
            {
                ctrl.need_render = true;
            }
            if let Some(due) = self.geometry_due
                && now >= due
            {
                self.geometry_due = None;
                let mut m = Map::new();
                m.insert("page".into(), json!(self.page));
                m.insert("windowWidth".into(), json!(self.applied_width));
                m.insert("windowHeight".into(), json!(ctrl.surface_height));
                m.insert("stackHeight".into(), json!(ctrl.surface_height));
                self.bridge.send("frontend-geometry", m);
            }
        }

        if self.last_heartbeat.elapsed() >= Duration::from_secs(4) {
            self.last_heartbeat = now;
            let mut m = Map::new();
            m.insert("open".into(), json!(ctrl.is_visible));
            m.insert("tab".into(), json!(self.page));
            self.bridge.send("frontend-heartbeat", m);
            if ctrl.is_visible {
                self.send_visibility(true);
            }
        }

        ctrl.want_width = Some(self.applied_width);
        ctrl.reduced_motion = self.reduced_motion;
        ctrl.next_wake = self.compute_next_wake(ctrl.is_visible);
    }

    fn has_open_overlay(&self) -> bool {
        self.page == "notes" && self.notes.has_open_overlay()
    }

    fn on_first_frame(&mut self) {
        self.page_enter_at = Instant::now();
        match self.page {
            "home" => self.home.reset_anim(),
            "notes" => self.notes.reset_anim(),
            "tools" => self.tools.reset_anim(),
            "hotspot" => self.hotspot.reset_anim(),
            "windows" => self.windows.reset_anim(),
            _ => {}
        }
    }

    fn on_escape(&mut self) -> bool {
        let mut actions = Vec::new();
        let handled = match self.page {
            "notes" => self.notes.handle_escape(),
            "hotspot" => self.hotspot.handle_escape(&mut actions),
            "windows" => self.windows.handle_escape(),
            _ => false,
        };
        if !actions.is_empty() {
            self.pending_actions.extend(actions);
            self.drain_view_actions();
        }
        handled
    }

    fn on_ctrl_digit(&mut self, digit: u32) -> bool {
        if (1..=5).contains(&digit) {
            self.select_page(PAGE_NAMES[(digit - 1) as usize], true);
            true
        } else {
            false
        }
    }

    fn on_ctrl_s(&mut self) -> bool {
        if self.page == "notes" {
            let mut actions = Vec::new();
            self.notes.flush_pending(&mut actions);
            self.pending_actions.extend(actions);
            self.drain_view_actions();
            true
        } else {
            false
        }
    }

    fn on_hidden(&mut self) {
        self.visible = false;
        self.home.reap_children();
        let mut actions = Vec::new();
        self.notes.on_hide(&mut actions);
        self.hotspot.on_hide(&mut actions);
        self.windows.on_hide();
        self.pending_actions.extend(actions);
        self.drain_view_actions();
        self.bridge.send_empty("flush");
        self.send_visibility(false);
    }

    fn on_shown(&mut self) {
        self.visible = true;
        self.page_enter_at = Instant::now();
        match self.page {
            "home" => {
                self.home.on_show(&self.waker);
                self.last_home_sample = Instant::now();
            }
            "notes" => self.notes.on_show(),
            "tools" => self.tools.on_show(),
            "hotspot" => self.hotspot.on_show(),
            "windows" => self.windows.on_show(),
            _ => {}
        }
        self.bridge.send_empty("refresh");
        self.send_visibility(true);
        self.geometry_due = Some(Instant::now() + Duration::from_millis(560));
    }

    fn on_shutdown(&mut self) {
        if self.bridge.is_exiting() {
            return;
        }
        let mut actions = Vec::new();
        self.notes.on_hide(&mut actions);
        self.hotspot.on_hide(&mut actions);
        self.windows.on_hide();
        self.pending_actions.extend(actions);
        self.drain_view_actions();
        self.bridge.send_empty("flush");
        self.send_visibility(false);
        self.bridge.set_exiting();
    }
}

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() {
    // Cap glibc per-thread malloc arenas so the 4-thread raster pool doesn't bloat heap RSS.
    unsafe {
        libc::mallopt(libc::M_ARENA_MAX, 2);
    }
    let args: Vec<String> = std::env::args().collect();
    let check_only = args.iter().any(|a| a == "--check");
    let bridge_dir = parse_arg(&args, "--bridge-dir").map(PathBuf::from);
    let instance = parse_arg(&args, "--instance").unwrap_or_else(|| "check".to_string());
    if !check_only && bridge_dir.is_none() {
        eprintln!("Missing private frontend transport (--bridge-dir)");
        std::process::exit(1);
    }

    let native_dir = plugin_native_dir();
    let helper_path = native_dir.join("..").join("helpers").join("system.py");
    let pal = load_palette(None);
    let waker = make_waker();
    let bridge = Bridge::new(
        bridge_dir.clone().unwrap_or_else(|| PathBuf::from("/tmp")),
        instance,
        helper_path,
        check_only,
        Arc::clone(&waker),
    );

    if check_only {
        let threads = std::env::var("CPUI_THREADS")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(4);
        let mut target = Offscreen::with_fonts(450.0, 1018.0, 1.0, &FontSet::default())
            .expect("cpui offscreen")
            .transparent(true)
            .with_threads(threads);
        let mut ctx = Context::new(pal.to_theme());
        ctx.profile_frames(true);
        let mut app = TideSidebarApp::new(bridge, waker, None, pal);
        let snap_dir = std::env::var("TIDE_SNAPSHOT_DIR").ok();
        let profile = std::env::var("CPUI_PROFILE").as_deref() == Ok("1");
        if snap_dir.is_some() || profile {
            seed_preview_state(&mut app);
        }
        app.reduced_motion = true;
        for page in PAGE_NAMES {
            app.page = page;
            app.page_enter_at = Instant::now() - Duration::from_secs(1);
            // Warm frame + measured steady-state frame
            ctx.frame(&mut target, &mut app);
            if profile {
                let mut sum_ms = 0.0f32;
                let mut paint_ms = 0.0f32;
                let iters = 10;
                for _ in 0..iters {
                    target.invalidate();
                    ctx.frame(&mut target, &mut app);
                    if let Some(ft) = ctx.frame_times().last() {
                        sum_ms += ft.total.as_secs_f32() * 1000.0;
                        paint_ms += ft.paint.as_secs_f32() * 1000.0;
                    }
                }
                app.reduced_motion = false;
                let mut anim_ms = 0.0f32;
                let mut anim_paint = 0.0f32;
                for i in 0..iters {
                    let age = Duration::from_millis(30 + (i as u64) * 14);
                    app.page_enter_at = Instant::now() - age;
                    target.invalidate();
                    ctx.frame(&mut target, &mut app);
                    if let Some(ft) = ctx.frame_times().last() {
                        anim_ms += ft.total.as_secs_f32() * 1000.0;
                        anim_paint += ft.paint.as_secs_f32() * 1000.0;
                    }
                }
                app.reduced_motion = true;
                eprintln!(
                    "profile {page:8}: steady={:.2}/{:.2}ms  anim={:.2}/{:.2}ms (total/paint)",
                    sum_ms / iters as f32,
                    paint_ms / iters as f32,
                    anim_ms / iters as f32,
                    anim_paint / iters as f32,
                );
            }
            if let Some(ref dir) = snap_dir {
                let snap = target.snapshot();
                let path = format!("{dir}/cpui_{page}.ppm");
                save_ppm(&path, snap.width, snap.height, &snap.pixels).expect("write snapshot");
            }
        }
        // Verification snapshots of the directional cascade + liquid rail bar.
        if let Some(ref dir) = snap_dir {
            app.reduced_motion = false;
            app.page = "home";
            ctx.frame(&mut target, &mut app);
            // Switch downward home -> tools so the rail bar stretches downward and cards glide up.
            app.select_page("tools", false);
            for (tag, sleep_ms) in [("t20", 20u64), ("t110", 90u64), ("t240", 130u64), ("t560", 320u64)] {
                std::thread::sleep(Duration::from_millis(sleep_ms));
                // Pump a few frames across the interval so springs step smoothly like 144Hz.
                let steps = (sleep_ms / 16).max(1);
                for _ in 0..steps {
                    target.invalidate();
                    ctx.frame(&mut target, &mut app);
                }
                let snap = target.snapshot();
                save_ppm(
                    &format!("{dir}/cpui_anim_{tag}.ppm"),
                    snap.width,
                    snap.height,
                    &snap.pixels,
                )
                .expect("write anim snapshot");
            }
            app.reduced_motion = true;
        }
        // Extra interactive overlay snapshots for Notes (picker popover & footer menu popover).
        if let Some(ref dir) = snap_dir {
            app.page = "notes";
            app.page_enter_at = Instant::now() - Duration::from_secs(1);
            ctx.frame(&mut target, &mut app);
            // Click the note selector pill (x≈210, y≈79) to open the floating picker popover.
            let click_at = |ctx: &mut Context, target: &mut Offscreen, app: &mut TideSidebarApp, x: f32, y: f32| {
                ctx.input.pointer = Some((x, y));
                ctx.input.down = true;
                ctx.input.pressed = true;
                ctx.frame(target, app);
                ctx.input.down = false;
                ctx.input.released = true;
                ctx.frame(target, app);
                // Let popover fade-in finish completely
                for _ in 0..20 {
                    std::thread::sleep(Duration::from_millis(12));
                    ctx.frame(target, app);
                }
            };
            click_at(&mut ctx, &mut target, &mut app, 210.0, 82.0);
            let snap = target.snapshot();
            save_ppm(&format!("{dir}/cpui_notes_picker.ppm"), snap.width, snap.height, &snap.pixels)
                .expect("write notes picker snapshot");
            // Dismiss picker (click outside at x=210, y=500), then click "..." menu button (x=408, y=978).
            click_at(&mut ctx, &mut target, &mut app, 210.0, 500.0);
            click_at(&mut ctx, &mut target, &mut app, 408.0, 976.0);
            let snap = target.snapshot();
            save_ppm(&format!("{dir}/cpui_notes_menu.ppm"), snap.width, snap.height, &snap.pixels)
                .expect("write notes menu snapshot");
        }
        if let Ok(cycles_s) = std::env::var("CPUI_STRESS_CYCLES")
            && let Ok(cycles) = cycles_s.parse::<usize>()
        {
            seed_preview_state(&mut app);
            app.reduced_motion = false;
            let read_mem = || -> String {
                let mut rss = String::new();
                let mut pss = String::new();
                let mut pd = String::new();
                if let Ok(txt) = std::fs::read_to_string("/proc/self/smaps_rollup") {
                    for line in txt.lines() {
                        if let Some(v) = line.strip_prefix("Rss:") {
                            rss = v.trim().to_string();
                        } else if let Some(v) = line.strip_prefix("Pss:") {
                            pss = v.trim().to_string();
                        } else if let Some(v) = line.strip_prefix("Private_Dirty:") {
                            pd = v.trim().to_string();
                        }
                    }
                }
                let mut heap_k = 0usize;
                let mut anon_k = 0usize;
                if let Ok(txt) = std::fs::read_to_string("/proc/self/smaps") {
                    let mut cur = "";
                    for line in txt.lines() {
                        if line.len() > 20 && line.contains('-') && line.contains(' ') {
                            cur = if line.contains("[heap]") {
                                "heap"
                            } else if line.split_whitespace().count() < 6 {
                                "anon"
                            } else {
                                ""
                            };
                        } else if let Some(v) = line.strip_prefix("Rss:") {
                            let kb: usize = v
                                .split_whitespace()
                                .next()
                                .and_then(|s| s.parse().ok())
                                .unwrap_or(0);
                            if cur == "heap" {
                                heap_k += kb;
                            } else if cur == "anon" {
                                anon_k += kb;
                            }
                        }
                    }
                }
                format!("RSS={rss} PSS={pss} PDirty={pd} heap={heap_k}kB anon={anon_k}kB")
            };
            for c in 1..=cycles {
                for page in PAGE_NAMES {
                    app.select_page(page, false);
                    for _ in 0..4 {
                        target.invalidate();
                        ctx.frame(&mut target, &mut app);
                    }
                }
                if c == 1 || c == 5 || c == 10 || c == 20 || c == 30 || c == cycles {
                    eprintln!("stress cycle {c:2}: {}", read_mem());
                }
            }
            let medium_mapped = std::fs::read_to_string("/proc/self/maps")
                .map(|m| m.contains("ResourceHanRoundedCN-Medium"))
                .unwrap_or(false);
            eprintln!("ResourceHanRoundedCN-Medium mapped: {medium_mapped}");
        }
        println!("native-check-cpui: widgets, palette and 5 pages constructed successfully");
        return;
    }

    let pal_file = user_config_dir().join("gtk-4.0").join("noctalia.css");
    let watcher = InotifyWatcher::new(bridge_dir.as_deref().unwrap(), &pal_file);
    let inotify_fd = watcher.as_ref().map(|w| w.fd()).unwrap_or(-1);
    let theme = pal.to_theme();
    let app = TideSidebarApp::new(bridge, waker, watcher, pal);
    let cfg = LayerConfig {
        namespace: "noctalia-tide-sidebar".to_string(),
        width: 450,
        initial_height: 1064,
        fonts: FontSet::default(),
        theme,
    };
    if let Err(err) = layer_host::run(cfg, app, inotify_fd) {
        eprintln!("sidebar: {err}");
        std::process::exit(1);
    }
}

fn seed_preview_state(app: &mut TideSidebarApp) {
    use crate::state::{
        CalcHistoryItem, HotspotState, NoteItem, NotesModel, StopwatchLap, WindowEntry,
        WorkspaceEntry,
    };
    app.home.sample_now();
    std::thread::sleep(Duration::from_millis(120));
    app.home.sample_now();
    app.state.notes.ready = true;
    app.state.notes.model = Some(NotesModel {
        version: 1,
        revision: 3,
        next_id: 6,
        active_id: "1".into(),
        notes: vec![
            NoteItem {
                id: "1".into(),
                title: "★ 发布前检查".into(),
                body: concat!(
                    "纯 Rust CPUI 侧边栏验收清单\n\n",
                    "1. 检查 5 个页面在 450px 宽度下无文字裁切与穿模。\n",
                    "2. 在此输入中文，确认 fcitx5 候选窗贴近光标。\n",
                    "3. 便签切换器改为浮动弹出层，不挤压正文区。\n",
                    "4. 工作区仅保留终端启动按钮。"
                )
                .into(),
                ..Default::default()
            },
            NoteItem {
                id: "2".into(),
                title: "★截图软件".into(),
                body: "测试无空格置顶前缀".into(),
                ..Default::default()
            },
            NoteItem {
                id: "3".into(),
                title: "1.1 学习计划".into(),
                body: "计组选择题 + 项目第三部分".into(),
                ..Default::default()
            },
            NoteItem {
                id: "4".into(),
                title: "日常记录".into(),
                body: "第四条示例便签".into(),
                ..Default::default()
            },
        ],
        trash: vec![NoteItem {
            id: "t1".into(),
            title: "已删除草稿".into(),
            body: String::new(),
            ..Default::default()
        }],
    });
    app.notes.sync_state(&app.state);
    app.state.calc.expression = "(12 + 3) × 4".into();
    app.state.calc.result = "60".into();
    app.state.calc.history = vec![CalcHistoryItem {
        expression: "450 + 16".into(),
        result: "466".into(),
    }];
    app.tools.sync_state(&app.state);
    app.state.timer.timer.status = "paused".into();
    app.state.timer.timer.duration_ms = 25_000;
    app.state.timer.timer.remaining_ms = 23_000;
    app.state.stopwatch.stopwatch.status = "paused".into();
    app.state.stopwatch.stopwatch.elapsed_ms = 18_420;
    app.state.stopwatch.stopwatch.laps = vec![
        StopwatchLap { index: 1, total_ms: 5_100, split_ms: 5_100 },
        StopwatchLap { index: 2, total_ms: 9_850, split_ms: 4_750 },
        StopwatchLap { index: 3, total_ms: 15_200, split_ms: 5_350 },
    ];
    app.state.system.loading = false;
    app.state.system.hotspot = HotspotState {
        available: true,
        on: Some(false),
        ssid: "Tide-AP-5G".into(),
        desired_ssid: "Tide-AP-5G".into(),
        desired_ssid_known: true,
        desired_band: "a".into(),
        desired_band_known: true,
        iface: "wlp4s0".into(),
        gateway: "10.42.0.1".into(),
        band: Some("a".into()),
        clients: None,
        ..Default::default()
    };
    app.hotspot.sync_state(&app.state);
    app.state.system.workspaces = vec![
        WorkspaceEntry { id: "1".into(), idx: 1, name: None, output: None, is_active: true, is_focused: true },
        WorkspaceEntry { id: "2".into(), idx: 2, name: None, output: None, is_active: false, is_focused: false },
    ];
    app.state.system.windows = vec![
        WindowEntry { id: "10".into(), app_id: "kitty".into(), title: "pang@arch: ~/noctalia-plugins/tide-sidebar".into(), workspace_id: Some("2".into()), focused: false },
        WindowEntry { id: "11".into(), app_id: "google-chrome".into(), title: "最长公共子序列代码纠错 - Google Gemini".into(), workspace_id: Some("1".into()), focused: true },
        WindowEntry { id: "12".into(), app_id: "md.obsidian.Obsidian".into(), title: "线性DP - 学习笔记 - Obsidian".into(), workspace_id: Some("1".into()), focused: false },
    ];
}

fn save_ppm(path: &str, width: u32, height: u32, pixels: &[u32]) -> std::io::Result<()> {
    use std::io::{BufWriter, Write};
    let mut w = BufWriter::new(std::fs::File::create(path)?);
    write!(w, "P6\n{width} {height}\n255\n")?;
    // Simulate a rich warm wallpaper gradient behind the 0.72 glass for visual check.
    let mut row = Vec::with_capacity((width as usize) * 3);
    for y in 0..height as usize {
        let vy = y as f32 / height.max(1) as f32;
        row.clear();
        for x in 0..width as usize {
            let vx = x as f32 / width.max(1) as f32;
            let br = 38.0 + 52.0 * (1.0 - vy) + 28.0 * vx;
            let bg = 46.0 + 38.0 * (1.0 - vy) + 18.0 * (1.0 - vx);
            let bb = 58.0 + 30.0 * vy + 40.0 * (1.0 - vx);
            let p = pixels[y * width as usize + x];
            let a = ((p >> 24) & 0xff) as f32 / 255.0;
            row.push((((p >> 16) & 0xff) as f32 + br * (1.0 - a)).clamp(0.0, 255.0) as u8);
            row.push((((p >> 8) & 0xff) as f32 + bg * (1.0 - a)).clamp(0.0, 255.0) as u8);
            row.push(((p & 0xff) as f32 + bb * (1.0 - a)).clamp(0.0, 255.0) as u8);
        }
        w.write_all(&row)?;
    }
    w.flush()
}
