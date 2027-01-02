mod bridge;
mod drawer;
mod palette;
mod state;
mod transport;
mod ui;
mod views;

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gdk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use serde_json::{Map, Value, json};

use crate::bridge::{Bridge, CHANNELS, watch_bridge};
use crate::drawer::{DRAWER_OPEN_MARGIN, DrawerController, SHELL_INSET, drawer_closed_offset};
use crate::palette::{PaletteState, palette_for};
use crate::state::{
    AppState, CalcSnapshot, ConfigSnapshot, ControlState, Feedback, NotesSnapshot, Preferences,
    StopwatchSnapshot, SystemSnapshot, TimerSnapshot,
};
use crate::views::home::HomeView;
use crate::views::hotspot::HotspotView;
use crate::views::notes::NotesView;
use crate::views::tools::ToolsView;
use crate::views::windows::WindowsView;
use crate::views::{AppCtx, View};

const PAGE_NAMES: &[&str] = &["home", "notes", "tools", "hotspot", "windows"];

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
    // Expected: <plugin>/native/bin/tide-sidebar-ui
    if let Some(native) = exe.parent().and_then(|p| p.parent()) {
        if native.join("style.css").is_file() {
            return native.to_path_buf();
        }
    }
    std::env::current_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join("native")
}

struct Shell {
    bridge: Rc<Bridge>,
    window: gtk::ApplicationWindow,
    app: gtk::Application,
    shell_box: gtk::Box,
    stack: gtk::Stack,
    page_hosts: HashMap<String, gtk::Box>,
    nav_buttons: HashMap<String, gtk::Button>,
    toast_revealer: gtk::Revealer,
    toast_label: gtk::Label,
    toast_timer: RefCell<Option<glib::SourceId>>,
    drawer: Rc<DrawerController>,
    state: Rc<RefCell<AppState>>,
    palette: Rc<RefCell<PaletteState>>,
    palette_provider: RefCell<Option<gtk::CssProvider>>,
    palette_monitor: RefCell<Option<gio::FileMonitor>>,
    bridge_monitor: RefCell<Option<gio::FileMonitor>>,
    heartbeat_id: RefCell<Option<glib::SourceId>>,
    geometry_id: RefCell<Option<glib::SourceId>>,
    views: RefCell<HashMap<String, Box<dyn View>>>,
    ctx: Rc<AppCtx>,
    visible: Cell<bool>,
    current_page: RefCell<String>,
    applied_width: Cell<i32>,
    native_dir: PathBuf,
    initialized_view_order: Cell<bool>,
}

impl Shell {
    fn reduced_motion(&self) -> bool {
        let s = self.state.borrow();
        s.preferences.reduced_motion || s.config.reduced_motion
    }

    fn apply_stylesheet(&self) -> Result<(), String> {
        let pal = palette_for(None);
        let sheet_path = self.native_dir.join("style.css");
        let sheet = fs::read_to_string(&sheet_path)
            .map_err(|e| format!("cannot read {}: {e}", sheet_path.display()))?;
        let css = format!("{}{sheet}", pal.css);
        let provider = gtk::CssProvider::new();
        let errors: Rc<RefCell<Vec<String>>> = Rc::new(RefCell::new(Vec::new()));
        let errs_cb = Rc::clone(&errors);
        provider.connect_parsing_error(move |_, _, err| {
            errs_cb.borrow_mut().push(err.message().to_string());
        });
        provider.load_from_string(&css);
        let collected = errors.borrow().clone();
        if !collected.is_empty() {
            return Err(format!("Invalid sidebar stylesheet: {}", collected.join("; ")));
        }
        if let Some(display) = gdk::Display::default() {
            if let Some(old) = self.palette_provider.borrow_mut().take() {
                gtk::style_context_remove_provider_for_display(&display, &old);
            }
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
            );
            *self.palette_provider.borrow_mut() = Some(provider);
        }
        ui::set_class(&self.window, "palette-dark", pal.dark);
        ui::set_class(&self.window, "palette-light", !pal.dark);
        *self.palette.borrow_mut() = pal;
        if !self.drawer.is_animating() {
            let target = if self.visible.get() {
                DRAWER_OPEN_MARGIN as f64
            } else {
                drawer_closed_offset(self.applied_width.get()) as f64
            };
            self.drawer.set_margin(target);
        }
        Ok(())
    }

    fn apply_config(&self) {
        let wanted = self.state.borrow().config.panel_width;
        let width = wanted.clamp(440, 640);
        if width == self.applied_width.get() {
            return;
        }
        self.applied_width.set(width);
        self.shell_box.set_size_request(width, -1);
        self.window.set_default_size(width, -1);
        if !self.visible.get() && !self.drawer.is_animating() {
            self.drawer.set_margin(drawer_closed_offset(width) as f64);
        }
    }

    fn ensure_view(&self, name: &str) {
        if self.views.borrow().contains_key(name) {
            return;
        }
        let ctx = Rc::clone(&self.ctx);
        let view: Box<dyn View> = match name {
            "home" => Box::new(HomeView::new(ctx)),
            "notes" => Box::new(NotesView::new(ctx)),
            "tools" => Box::new(ToolsView::new(ctx)),
            "hotspot" => Box::new(HotspotView::new(ctx)),
            "windows" => Box::new(WindowsView::new(ctx)),
            _ => Box::new(HomeView::new(ctx)),
        };
        if let Some(host) = self.page_hosts.get(name) {
            host.append(&view.widget());
        }
        self.views.borrow_mut().insert(name.to_string(), view);
    }

    fn toast(&self, text: &str, is_error: bool) {
        self.toast_label.set_label(text);
        if !text.is_empty() {
            self.toast_revealer.set_visible(true);
        }
        self.toast_revealer.set_reveal_child(!text.is_empty());
        ui::set_class(&self.toast_revealer, "error", is_error);
        ui::set_class(&self.toast_revealer, "success", !is_error);
        if let Some(old) = self.toast_timer.borrow_mut().take() {
            old.remove();
        }
        let stay = if is_error { 6000 } else { 3600 };
        let rev = self.toast_revealer.clone();
        *self.toast_timer.borrow_mut() = Some(glib::timeout_add_local_once(
            Duration::from_millis(stay),
            move || {
                rev.set_reveal_child(false);
            },
        ));
    }

    fn update_page(&self, force: bool, changed: &[String]) {
        if !self.visible.get() {
            return;
        }
        let cur = self.current_page.borrow().clone();
        let needed: &[&str] = match cur.as_str() {
            "home" => &["notes", "timer", "stopwatch", "system", "config", "preferences"],
            "notes" => &["notes", "preferences", "config"],
            "tools" => &["timer", "calc", "stopwatch", "config", "preferences"],
            "hotspot" => &["system", "feedback", "config", "preferences"],
            "windows" => &["system", "config", "preferences"],
            _ => &[],
        };
        if !force && !changed.iter().any(|c| needed.contains(&c.as_str())) {
            return;
        }
        let st = self.state.borrow().clone();
        if let Some(view) = self.views.borrow().get(&cur) {
            view.update(&st);
        }
    }

    fn play_page_in(self: &Rc<Self>, name: &str) {
        let Some(widget) = self.views.borrow().get(name).map(|v| v.widget()) else {
            return;
        };
        widget.remove_css_class("page-in");
        let me = Rc::clone(self);
        let page_name = name.to_string();
        glib::timeout_add_local_once(Duration::from_millis(16), move || {
            if me.visible.get() && *me.current_page.borrow() == page_name {
                widget.add_css_class("page-in");
            }
        });
    }

    fn report_geometry_soon(self: &Rc<Self>) {
        if self.bridge.check_only || !self.visible.get() || self.geometry_id.borrow().is_some() {
            return;
        }
        let me = Rc::clone(self);
        *self.geometry_id.borrow_mut() = Some(glib::timeout_add_local_once(
            Duration::from_millis(560),
            move || {
                me.geometry_id.borrow_mut().take();
                if !me.visible.get() {
                    return;
                }
                let mut m = Map::new();
                m.insert("page".into(), json!(me.current_page.borrow().as_str()));
                m.insert("windowWidth".into(), json!(me.window.width()));
                m.insert("windowHeight".into(), json!(me.window.height()));
                m.insert("stackHeight".into(), json!(me.stack.height()));
                me.bridge.send("frontend-geometry", m);
            },
        ));
    }

    fn send_visibility(&self, open: bool) {
        let mut m = Map::new();
        m.insert("open".into(), json!(open));
        m.insert("tab".into(), json!(self.current_page.borrow().as_str()));
        self.bridge.send("visibility", m);
    }

    fn select_page(self: &Rc<Self>, raw_name: &str, save: bool) {
        let name = normalize_page(raw_name);
        let same = *self.current_page.borrow() == name
            && self.stack.visible_child_name().as_deref() == Some(name);
        if same && self.initialized_view_order.get() {
            self.update_page(true, &[]);
            return;
        }
        self.initialized_view_order.set(true);
        let prev = self.current_page.borrow().clone();
        if self.visible.get() {
            if let Some(v) = self.views.borrow().get(&prev) {
                v.on_hide();
            }
        }
        if let Some(v) = self.views.borrow().get(&prev) {
            v.widget().remove_css_class("page-in");
        }
        self.ensure_view(name);
        *self.current_page.borrow_mut() = name.to_string();
        let dur = if self.visible.get() {
            ui::motion_ms(self.reduced_motion(), "page")
        } else {
            0
        };
        self.stack.set_transition_duration(dur);
        self.stack.set_visible_child_name(name);
        for (p, btn) in &self.nav_buttons {
            ui::set_class(btn, "selected", p == name);
        }
        self.update_page(true, &[]);
        if self.visible.get() {
            if let Some(v) = self.views.borrow().get(name) {
                v.on_show();
            }
            self.play_page_in(name);
            self.send_visibility(true);
            self.report_geometry_soon();
        }
        if save {
            let mut m = Map::new();
            m.insert("tab".into(), json!(name));
            m.insert("reducedMotion".into(), json!(self.state.borrow().preferences.reduced_motion));
            self.bridge.send("preferences", m);
        }
    }

    fn set_visible(self: &Rc<Self>, wanted: bool, page: Option<&str>) {
        if let Some(p) = page {
            self.select_page(p, false);
        }
        if wanted == self.visible.get() {
            self.drawer.cancel();
            let target = if wanted {
                DRAWER_OPEN_MARGIN as f64
            } else {
                drawer_closed_offset(self.applied_width.get()) as f64
            };
            self.drawer.set_margin(target);
            if wanted {
                self.window.set_can_target(true);
                self.window.set_keyboard_mode(KeyboardMode::OnDemand);
                if !self.window.is_mapped() {
                    self.window.present();
                }
                let cur = self.current_page.borrow().clone();
                if let Some(v) = self.views.borrow().get(&cur) {
                    v.on_show();
                }
            } else {
                self.window.set_can_target(false);
            }
            return;
        }
        self.visible.set(wanted);
        let cur = self.current_page.borrow().clone();
        if wanted {
            self.window.remove_css_class("drawer-parked");
            self.window.remove_css_class("sidebar-hidden");
            self.window.set_keyboard_mode(KeyboardMode::OnDemand);
            self.window.set_can_target(true);
            if !self.window.is_mapped() {
                self.window.present();
            }
            self.update_page(true, &[]);
            if let Some(v) = self.views.borrow().get(&cur) {
                v.on_show();
            }
            self.play_page_in(&cur);
            let from = self.drawer.current_margin().min(DRAWER_OPEN_MARGIN as f64);
            let dur = ui::motion_ms(self.reduced_motion(), "drawer_open");
            self.drawer.animate(from, DRAWER_OPEN_MARGIN as f64, dur, || {});
            self.send_visibility(true);
            self.report_geometry_soon();
        } else {
            self.window.add_css_class("sidebar-hidden");
            gtk::prelude::GtkWindowExt::set_focus(&self.window, gtk::Widget::NONE);
            self.window.set_keyboard_mode(KeyboardMode::None);
            if let Some(v) = self.views.borrow().get(&cur) {
                v.on_hide();
            }
            self.bridge.send("flush", Map::new());
            self.send_visibility(false);
            let from = self.drawer.current_margin();
            let to = drawer_closed_offset(self.applied_width.get()) as f64;
            let dur = ui::motion_ms(self.reduced_motion(), "drawer_close");
            let me = Rc::clone(self);
            self.drawer.animate(from, to, dur, move || {
                if !me.visible.get() {
                    me.window.add_css_class("drawer-parked");
                    me.window.set_can_target(false);
                }
            });
        }
    }

    fn apply_control(self: &Rc<Self>, ctrl: ControlState) {
        if ctrl.serial <= self.bridge.last_control() {
            return;
        }
        self.bridge.set_last_control(ctrl.serial);
        if ctrl.quit {
            self.shutdown();
            return;
        }
        let reduced = ctrl.reduced_motion;
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_enable_animations(!reduced);
        }
        ui::set_class(&self.window, "reduced-motion", reduced);
        self.stack.set_transition_duration(ui::motion_ms(reduced, "page"));
        self.toast_revealer.set_transition_duration(ui::motion_ms(reduced, "toast"));
        let page = if ctrl.page.is_empty() {
            None
        } else {
            Some(ctrl.page.as_str())
        };
        self.set_visible(ctrl.visible, page);
        self.send_visibility(self.visible.get());
    }

    fn read_channel(self: &Rc<Self>, name: &str) -> bool {
        let Some(packet) = self.bridge.read_channel_file(name) else {
            return false;
        };
        let inst = packet.get("instance").and_then(Value::as_str).unwrap_or("");
        if inst != self.bridge.instance {
            if name == "control" && !self.bridge.check_only {
                self.shutdown();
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
                    if !fb.message.is_empty() && self.visible.get() {
                        self.toast(&fb.message, !fb.ok);
                    }
                    self.state.borrow_mut().feedback = Some(fb);
                    return true;
                }
            }
            "notes" => {
                if let Ok(v) = serde_json::from_value::<NotesSnapshot>(data) {
                    self.state.borrow_mut().notes = v;
                    return true;
                }
            }
            "timer" => {
                if let Ok(v) = serde_json::from_value::<TimerSnapshot>(data) {
                    self.state.borrow_mut().timer = v;
                    return true;
                }
            }
            "stopwatch" => {
                if let Ok(v) = serde_json::from_value::<StopwatchSnapshot>(data) {
                    self.state.borrow_mut().stopwatch = v;
                    return true;
                }
            }
            "system" => {
                if let Ok(v) = serde_json::from_value::<SystemSnapshot>(data) {
                    self.state.borrow_mut().system = v;
                    return true;
                }
            }
            "calc" => {
                if let Ok(v) = serde_json::from_value::<CalcSnapshot>(data) {
                    self.state.borrow_mut().calc = v;
                    return true;
                }
            }
            "preferences" => {
                if let Ok(v) = serde_json::from_value::<Preferences>(data) {
                    self.state.borrow_mut().preferences = v;
                    return true;
                }
            }
            "config" => {
                if let Ok(v) = serde_json::from_value::<ConfigSnapshot>(data) {
                    self.state.borrow_mut().config = v;
                    return true;
                }
            }
            _ => {}
        }
        false
    }

    fn flush_reads(self: &Rc<Self>, names: &[String]) {
        let mut changed = Vec::new();
        for name in names {
            if name != "control" && self.read_channel(name) {
                changed.push(name.clone());
            }
        }
        self.apply_config();
        if names.iter().any(|n| n == "control") {
            let _ = self.read_channel("control");
        }
        self.update_page(false, &changed);
    }

    fn shutdown(&self) {
        if self.bridge.is_exiting() {
            return;
        }
        for view in self.views.borrow().values() {
            view.on_hide();
        }
        self.bridge.send("flush", Map::new());
        self.send_visibility(false);
        self.bridge.set_exiting();
        if let Some(m) = self.bridge_monitor.borrow_mut().take() {
            m.cancel();
        }
        if let Some(m) = self.palette_monitor.borrow_mut().take() {
            m.cancel();
        }
        if let Some(id) = self.heartbeat_id.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.geometry_id.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.toast_timer.borrow_mut().take() {
            id.remove();
        }
        self.drawer.cancel();
        self.bridge.kill_helpers();
        self.app.quit();
    }
}

fn parse_arg(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() {
    // Clear loader override before spawning any child helper process.
    // Safe: called single-threaded at program entry before GTK starts.
    unsafe {
        std::env::remove_var("LD_PRELOAD");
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
    let bridge = Bridge::new(
        bridge_dir.unwrap_or_else(|| PathBuf::from("/tmp")),
        instance.clone(),
        helper_path,
        check_only,
    );

    let sanitized: String = instance
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' })
        .collect();
    let app_id = format!("org.noctalia.TideSidebar.r{sanitized}");
    let app = gtk::Application::builder()
        .application_id(&app_id)
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();

    let startup_failed = Rc::new(Cell::new(false));
    let failed_cb = Rc::clone(&startup_failed);
    let bridge_startup = Rc::clone(&bridge);
    let native_dir_startup = native_dir.clone();

    app.connect_startup(move |app| {
        if let Some(settings) = gtk::Settings::default() {
            settings.set_gtk_icon_theme_name(Some("Adwaita"));
        }
        let hold_guard = Box::leak(Box::new(app.hold()));
        let _ = hold_guard;

        let window = gtk::ApplicationWindow::builder()
            .application(app)
            .title("侧边栏")
            .decorated(false)
            .default_width(450)
            .build();
        window.add_css_class("tide-window");
        window.add_css_class("sidebar-hidden");

        if !gtk4_layer_shell::is_supported() {
            let msg = "Wayland layer-shell unavailable; check the local loader command";
            eprintln!("sidebar: {msg}");
            if !bridge_startup.check_only {
                let mut m = Map::new();
                m.insert("message".into(), json!(msg));
                bridge_startup.send("frontend-error", m);
            }
            failed_cb.set(true);
            app.quit();
            return;
        }
        window.init_layer_shell();
        if !window.is_layer_window() {
            let msg = "Unable to create a Wayland layer surface";
            eprintln!("sidebar: {msg}");
            if !bridge_startup.check_only {
                let mut m = Map::new();
                m.insert("message".into(), json!(msg));
                bridge_startup.send("frontend-error", m);
            }
            failed_cb.set(true);
            app.quit();
            return;
        }
        window.set_namespace(Some("noctalia-tide-sidebar"));
        window.set_layer(Layer::Top);
        window.set_anchor(Edge::Left, true);
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Bottom, true);
        window.set_margin(Edge::Left, SHELL_INSET);
        window.set_margin(Edge::Top, SHELL_INSET);
        window.set_margin(Edge::Bottom, SHELL_INSET);
        window.set_keyboard_mode(KeyboardMode::OnDemand);
        window.set_exclusive_zone(0);

        let shell_box = ui::hbox(12, &["sidebar-shell"]);
        shell_box.set_size_request(450, -1);

        let rail = ui::vbox(7, &["tab-rail"]);
        rail.set_size_request(64, -1);
        let nav_defs = [
            ("home", "首页", "user-home-symbolic"),
            ("notes", "便签", "accessories-text-editor-symbolic"),
            ("tools", "工具", "accessories-calculator-symbolic"),
            ("hotspot", "热点", "network-wireless-symbolic"),
            ("windows", "窗口", "view-grid-symbolic"),
        ];
        let mut nav_buttons = HashMap::new();
        for (page, text, glyph) in nav_defs {
            let btn = gtk::Button::builder().tooltip_text(text).build();
            btn.add_css_class("nav-button");
            btn.add_css_class(&format!("nav-{page}"));
            let child = ui::vbox(4, &[]);
            child.set_halign(gtk::Align::Center);
            child.set_valign(gtk::Align::Center);
            child.append(&ui::icon(glyph, 20));
            child.append(&ui::label(text, &["nav-label"]));
            btn.set_child(Some(&child));
            nav_buttons.insert(page.to_string(), btn.clone());
            rail.append(&btn);
        }
        let spacer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        spacer.set_vexpand(true);
        rail.append(&spacer);
        let close_btn = ui::icon_button("chevron-left", "收起 · Super+Shift+W", &["close-button"]);
        rail.append(&close_btn);

        let right = ui::vbox(6, &["content-column"]);
        right.set_hexpand(true);
        right.set_vexpand(true);
        let stack = gtk::Stack::builder()
            .hexpand(true)
            .vexpand(true)
            .transition_type(gtk::StackTransitionType::SlideLeftRight)
            .transition_duration(ui::duration::PAGE)
            .build();
        let mut page_hosts = HashMap::new();
        for page in PAGE_NAMES {
            let host = ui::vbox(0, &[]);
            host.set_hexpand(true);
            host.set_vexpand(true);
            stack.add_named(&host, Some(page));
            page_hosts.insert((*page).to_string(), host);
        }
        right.append(&stack);

        let toast_revealer = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideUp)
            .transition_duration(ui::duration::TOAST)
            .visible(false)
            .build();
        toast_revealer.add_css_class("toast");
        let toast_label = gtk::Label::builder()
            .wrap(true)
            .xalign(0.0)
            .max_width_chars(42)
            .build();
        toast_revealer.set_child(Some(&toast_label));

        shell_box.append(&rail);
        shell_box.append(&right);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&shell_box));
        let toast_host = ui::vbox(0, &[]);
        toast_host.set_valign(gtk::Align::End);
        toast_host.set_can_target(false);
        toast_host.set_margin_start(14);
        toast_host.set_margin_end(14);
        toast_host.set_margin_bottom(76);
        toast_host.append(&toast_revealer);
        overlay.add_overlay(&toast_host);
        window.set_child(Some(&overlay));

        let state = Rc::new(RefCell::new(AppState::default()));
        let palette = Rc::new(RefCell::new(palette_for(None)));
        let drawer = DrawerController::new(window.clone());

        let toast_slot: Rc<RefCell<Option<Rc<Shell>>>> = Rc::new(RefCell::new(None));
        let ts_toast = Rc::clone(&toast_slot);
        let st_ctx = Rc::clone(&state);
        let pal_ctx = Rc::clone(&palette);
        let ctx = Rc::new(AppCtx {
            bridge: Rc::clone(&bridge_startup),
            state_fn: Box::new(move || st_ctx.borrow().clone()),
            toast_fn: Box::new(move |msg, is_err| {
                if let Some(sh) = ts_toast.borrow().as_ref() {
                    sh.toast(msg, is_err);
                }
            }),
            copy_fn: Box::new(|text| {
                if let Some(display) = gdk::Display::default() {
                    display.clipboard().set_text(text);
                    true
                } else {
                    false
                }
            }),
            clear_clipboard_fn: Box::new(|expected| {
                let target = expected.to_string();
                if target.is_empty() {
                    return;
                }
                if let Some(display) = gdk::Display::default() {
                    let cb = display.clipboard();
                    let cb_set = cb.clone();
                    cb.read_text_async(gio::Cancellable::NONE, move |res| {
                        if let Ok(Some(cur)) = res {
                            if cur.as_str() == target {
                                cb_set.set_text("");
                            }
                        }
                    });
                }
            }),
            palette_fn: Box::new(move || pal_ctx.borrow().clone()),
        });

        let shell = Rc::new(Shell {
            bridge: Rc::clone(&bridge_startup),
            window: window.clone(),
            app: app.clone(),
            shell_box,
            stack,
            page_hosts,
            nav_buttons: nav_buttons.clone(),
            toast_revealer: toast_revealer.clone(),
            toast_label,
            toast_timer: RefCell::new(None),
            drawer,
            state,
            palette,
            palette_provider: RefCell::new(None),
            palette_monitor: RefCell::new(None),
            bridge_monitor: RefCell::new(None),
            heartbeat_id: RefCell::new(None),
            geometry_id: RefCell::new(None),
            views: RefCell::new(HashMap::new()),
            ctx,
            visible: Cell::new(false),
            current_page: RefCell::new("home".to_string()),
            applied_width: Cell::new(0),
            native_dir: native_dir_startup.clone(),
            initialized_view_order: Cell::new(false),
        });
        *toast_slot.borrow_mut() = Some(Rc::clone(&shell));

        if let Err(err) = shell.apply_stylesheet() {
            eprintln!("sidebar: {err}");
            if !bridge_startup.check_only {
                let mut m = Map::new();
                m.insert("message".into(), json!(err.chars().take(240).collect::<String>()));
                bridge_startup.send("frontend-error", m);
            }
            failed_cb.set(true);
            app.quit();
            return;
        }
        shell.apply_config();

        // Hide toast when reveal animation finishes.
        {
            let tr = toast_revealer.clone();
            toast_revealer.connect_child_revealed_notify(move |r| {
                if !r.reveals_child() && !r.is_child_revealed() {
                    tr.set_visible(false);
                }
            });
        }

        // Rail buttons
        for (page, btn) in &nav_buttons {
            let sh = Rc::clone(&shell);
            let p = page.clone();
            btn.connect_clicked(move |_| sh.select_page(&p, true));
        }
        {
            let sh = Rc::clone(&shell);
            close_btn.connect_clicked(move |_| sh.set_visible(false, None));
        }
        {
            let sh = Rc::clone(&shell);
            window.connect_close_request(move |_| {
                sh.set_visible(false, None);
                glib::Propagation::Stop
            });
        }
        {
            let sh = Rc::clone(&shell);
            window.connect_destroy(move |_| sh.shutdown());
        }

        // Keyboard capture: Esc and Ctrl+1..5
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let sh = Rc::clone(&shell);
            keys.connect_key_pressed(move |_, key, _, mods| {
                if key == gdk::Key::Escape {
                    let cur = sh.current_page.borrow().clone();
                    let handled = sh
                        .views
                        .borrow()
                        .get(&cur)
                        .is_some_and(|v| v.handle_escape());
                    if !handled {
                        sh.set_visible(false, None);
                    }
                    return glib::Propagation::Stop;
                }
                if mods.contains(gdk::ModifierType::CONTROL_MASK) {
                    let raw = key.to_unicode();
                    if let Some(ch) = raw {
                        if let Some(idx) = ch.to_digit(10) {
                            if idx >= 1 && (idx as usize) <= PAGE_NAMES.len() {
                                sh.select_page(PAGE_NAMES[(idx - 1) as usize], true);
                                return glib::Propagation::Stop;
                            }
                        }
                    }
                }
                glib::Propagation::Proceed
            });
        }
        window.add_controller(keys);

        // Initial page follows default config (`home`), later overridden by control.json.
        shell.select_page("home", false);

        if bridge_startup.check_only {
            let st = shell.state.borrow().clone();
            for name in PAGE_NAMES {
                shell.ensure_view(name);
                if let Some(v) = shell.views.borrow().get(*name) {
                    v.update(&st);
                }
            }
            println!("native-check-rs: GTK widgets and CSS constructed successfully");
            let app_q = app.clone();
            glib::idle_add_local_once(move || app_q.quit());
            return;
        }

        // Watch palette file hot reloads (120ms debounce).
        let pal_file = gio::File::for_path(
            glib::user_config_dir().join("gtk-4.0").join("noctalia.css"),
        );
        if let Ok(mon) = pal_file.monitor_file(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE) {
            let reload_id: Rc<RefCell<Option<glib::SourceId>>> = Rc::new(RefCell::new(None));
            let sh = Rc::clone(&shell);
            mon.connect_changed(move |_, _, _, _| {
                if let Some(old) = reload_id.borrow_mut().take() {
                    old.remove();
                }
                let sh_r = Rc::clone(&sh);
                let rid_clear = Rc::clone(&reload_id);
                *reload_id.borrow_mut() = Some(glib::timeout_add_local_once(
                    Duration::from_millis(120),
                    move || {
                        rid_clear.borrow_mut().take();
                        if let Err(err) = sh_r.apply_stylesheet() {
                            eprintln!("sidebar: palette reload failed: {err}");
                        }
                    },
                ));
            });
            *shell.palette_monitor.borrow_mut() = Some(mon);
        }

        // Park off-screen before first map so the surface stays hot with 1px on screen.
        shell.drawer.set_margin(drawer_closed_offset(shell.applied_width.get()) as f64);
        {
            let sh = Rc::clone(&shell);
            window.connect_map(move |_| {
                if !sh.visible.get() {
                    sh.drawer.set_margin(drawer_closed_offset(sh.applied_width.get()) as f64);
                }
            });
        }
        window.set_can_target(false);
        window.present();

        // Watch bridge dir and do initial read.
        let sh_watch = Rc::clone(&shell);
        if let Ok(mon) = watch_bridge(&bridge_startup.bridge_dir, move |names| {
            sh_watch.flush_reads(&names);
        }) {
            *shell.bridge_monitor.borrow_mut() = Some(mon);
        }
        let initial: Vec<String> = CHANNELS.iter().map(|s| (*s).to_string()).collect();
        shell.flush_reads(&initial);

        bridge_startup.send("frontend-ready", Map::new());

        // 4s heartbeat
        let sh_hb = Rc::clone(&shell);
        *shell.heartbeat_id.borrow_mut() = Some(glib::timeout_add_local(
            Duration::from_secs(4),
            move || {
                let mut m = Map::new();
                m.insert("open".into(), json!(sh_hb.visible.get()));
                m.insert("tab".into(), json!(sh_hb.current_page.borrow().as_str()));
                sh_hb.bridge.send("frontend-heartbeat", m);
                if sh_hb.visible.get() {
                    sh_hb.send_visibility(true);
                }
                glib::ControlFlow::Continue
            },
        ));

        // Clean shutdown on SIGTERM / SIGINT (async-signal-safe flag).
        static SHUTDOWN_FLAG: std::sync::atomic::AtomicBool =
            std::sync::atomic::AtomicBool::new(false);
        extern "C" fn on_term(_sig: libc::c_int) {
            SHUTDOWN_FLAG.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        unsafe {
            libc::signal(libc::SIGTERM, on_term as *const () as libc::sighandler_t);
            libc::signal(libc::SIGINT, on_term as *const () as libc::sighandler_t);
        }
        {
            let sh = Rc::clone(&shell);
            glib::timeout_add_local(Duration::from_millis(250), move || {
                if SHUTDOWN_FLAG.load(std::sync::atomic::Ordering::SeqCst) {
                    sh.shutdown();
                    return glib::ControlFlow::Break;
                }
                glib::ControlFlow::Continue
            });
        }
    });

    app.connect_activate(|_| {});
    app.run_with_args(&[] as &[&str]);
    if startup_failed.get() {
        std::process::exit(1);
    }
}
