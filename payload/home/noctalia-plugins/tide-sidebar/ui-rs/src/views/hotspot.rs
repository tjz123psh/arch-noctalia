use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use serde_json::{Map, json};

use crate::bridge::write_private_request;
use crate::state::{AppState, SystemSnapshot, clean_text};
use crate::ui;
use crate::views::{AppCtx, View};

struct PendingOp {
    kind: String,
    saw_busy: bool,
    feedback_at: i64,
}

pub struct HotspotView {
    ctx: Rc<AppCtx>,
    widget: gtk::Box,
    shown: Cell<bool>,
    generation: Cell<u64>,
    reveal_gen: Cell<u64>,
    secret_copied: RefCell<String>,
    last_feedback: Cell<i64>,
    current: RefCell<SystemSnapshot>,
    initialized: Cell<bool>,
    editing: Cell<bool>,
    setting_fields: Cell<bool>,
    desired_band: RefCell<String>,
    intent: RefCell<Option<String>>,
    preparing: Cell<bool>,
    owned_path: RefCell<Option<String>>,
    operation: RefCell<Option<PendingOp>>,
    secret_visible: Cell<bool>,
    revealing: Cell<bool>,
    secret_timer: RefCell<Option<glib::SourceId>>,
    op_timer: RefCell<Option<glib::SourceId>>,
    // Widgets
    refresh_btn: gtk::Button,
    status_card: gtk::Box,
    status_lbl: gtk::Label,
    network_name: gtk::Label,
    actual_band: gtk::Label,
    iface_val: gtk::Label,
    gateway_val: gtk::Label,
    clients_row: gtk::Box,
    clients_val: gtk::Label,
    power_btn: gtk::Button,
    power_lbl: gtk::Label,
    status_error: gtk::Label,
    ssid_entry: gtk::Entry,
    pass_entry: gtk::PasswordEntry,
    band24: gtk::ToggleButton,
    band5: gtk::ToggleButton,
    pending_lbl: gtk::Label,
    apply_btn: gtk::Button,
    reset_btn: gtk::Button,
    confirm_rev: gtk::Revealer,
    confirm_title: gtk::Label,
    confirm_desc: gtk::Label,
    cancel_btn: gtk::Button,
    accept_btn: gtk::Button,
    accept_lbl: gtk::Label,
    reveal_btn: gtk::Button,
    reveal_lbl: gtk::Label,
    copy_btn: gtk::Button,
    secret_rev: gtk::Revealer,
    saved_pass: gtk::Entry,
    op_warning: gtk::Label,
}

fn named_button(text: &str, glyph: &str, names: &[&str]) -> (gtk::Button, gtk::Label) {
    let btn = ui::button("", Some(glyph), names);
    let lbl = ui::label(text, &[]);
    if let Some(inner) = btn.child().and_downcast::<gtk::Box>() {
        inner.append(&lbl);
    }
    (btn, lbl)
}

impl HotspotView {
    pub fn new(ctx: Rc<AppCtx>) -> Rc<Self> {
        let root = ui::vbox(10, &[]);
        root.set_vexpand(true);
        root.set_hexpand(true);

        let header = ui::hbox(8, &["page-header", "scroll-gutter"]);
        let title = ui::label("热点", &["page-title"]);
        title.set_hexpand(true);
        let refresh_btn = ui::icon_button("refresh", "刷新", &[]);
        header.append(&title);
        header.append(&refresh_btn);
        root.append(&header);

        let body = ui::vbox(12, &["scroll-gutter"]);
        root.append(&ui::scrolled(&body));

        let status_card = ui::card(&["hotspot-card", "rise", "rise-0"]);
        let summary = ui::hbox(10, &["status-summary"]);
        summary.append(&ui::icon("wifi", 22));
        let sum_text = ui::vbox(4, &[]);
        sum_text.set_hexpand(true);
        let status_lbl = ui::label("正在获取状态", &["section-title", "status"]);
        let network_name = ui::label("—", &[]);
        sum_text.append(&status_lbl);
        sum_text.append(&network_name);
        summary.append(&sum_text);
        status_card.append(&summary);

        let make_detail = |name: &str| {
            let row = ui::hbox(12, &["status-row", "mac-sep", "rise", "rise-2"]);
            let cap = ui::label(name, &["muted"]);
            cap.set_hexpand(true);
            let val = ui::label("—", &[]);
            val.set_xalign(1.0);
            row.append(&cap);
            row.append(&val);
            status_card.append(&row);
            (row, val)
        };
        let (_, actual_band) = make_detail("实际频段");
        let (_, iface_val) = make_detail("无线网卡");
        let (_, gateway_val) = make_detail("热点网关");
        let (clients_row, clients_val) = make_detail("已连接设备");
        ui::set_visible(&clients_row, false);

        let (power_btn, power_lbl) = named_button("开启热点", "power", &["primary"]);
        power_btn.set_tooltip_text(Some("开启或关闭热点"));
        status_card.append(&power_btn);
        let status_error = ui::paragraph("", &["warning"]);
        ui::set_visible(&status_error, false);
        status_card.append(&status_error);
        body.append(&status_card);

        let form = ui::card(&["hotspot-card", "rise", "rise-1"]);
        form.append(&ui::label("热点设置", &["section-title"]));
        let form_row = |text: &str, control: &gtk::Widget, first: bool| {
            let r = ui::hbox(10, &["form-row"]);
            if !first {
                r.add_css_class("mac-sep");
            }
            let lbl = ui::label(text, &["form-row-label"]);
            lbl.set_size_request(64, -1);
            control.set_hexpand(true);
            r.append(&lbl);
            r.append(control);
            r
        };
        let ssid_entry = gtk::Entry::builder()
            .hexpand(true)
            .placeholder_text("热点名称")
            .tooltip_text("热点名称，最多 32 个 UTF-8 字节")
            .build();
        ssid_entry.add_css_class("field-muted");
        form.append(&form_row("名称", ssid_entry.upcast_ref(), true));

        let pass_entry = gtk::PasswordEntry::builder()
            .hexpand(true)
            .show_peek_icon(true)
            .placeholder_text("留空沿用已保存密码")
            .tooltip_text("新密码只留在本页，离开后清除")
            .build();
        pass_entry.add_css_class("field-muted");
        form.append(&form_row("新密码", pass_entry.upcast_ref(), false));

        let bands = ui::hbox(8, &["segmented"]);
        let band24 = gtk::ToggleButton::builder()
            .label("2.4 GHz")
            .hexpand(true)
            .active(true)
            .tooltip_text("2.4 GHz · 兼容性更好")
            .build();
        band24.add_css_class("glass-button");
        let band5 = gtk::ToggleButton::builder()
            .label("5 GHz")
            .hexpand(true)
            .tooltip_text("5 GHz · 启动失败时脚本可能回落到 2.4 GHz")
            .build();
        band5.add_css_class("glass-button");
        band5.set_group(Some(&band24));
        bands.append(&band24);
        bands.append(&band5);
        form.append(&form_row("频段", bands.upcast_ref(), false));

        let pending_lbl = ui::paragraph("修改后需应用到正在运行的热点。", &["muted"]);
        form.append(&pending_lbl);
        let form_actions = ui::hbox(8, &[]);
        let apply_btn = ui::button("应用设置", Some("check"), &["primary"]);
        apply_btn.set_hexpand(true);
        let reset_btn = ui::button("恢复已保存", Some("rotate-clockwise"), &["soft-button"]);
        reset_btn.set_tooltip_text(Some("使用当前设置"));
        form_actions.append(&apply_btn);
        form_actions.append(&reset_btn);
        form.append(&form_actions);
        body.append(&form);

        let confirm_rev = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ui::duration::REVEAL)
            .build();
        let confirm_card = ui::card(&["hotspot-card"]);
        let confirm_title = ui::label("", &["section-title"]);
        let confirm_desc = ui::paragraph("", &["warning"]);
        confirm_card.append(&confirm_title);
        confirm_card.append(&confirm_desc);
        let conf_btns = ui::hbox(8, &[]);
        let cancel_btn = ui::button("取消", None, &[]);
        cancel_btn.set_hexpand(true);
        let (accept_btn, accept_lbl) = named_button("继续", "check", &["primary"]);
        accept_btn.set_hexpand(true);
        accept_btn.set_tooltip_text(Some("确认热点操作"));
        conf_btns.append(&cancel_btn);
        conf_btns.append(&accept_btn);
        confirm_card.append(&conf_btns);
        confirm_rev.set_child(Some(&confirm_card));
        body.append(&confirm_rev);

        let saved_card = ui::card(&["hotspot-card", "rise", "rise-2"]);
        saved_card.append(&ui::label("已保存密码", &["section-title"]));
        let saved_btns = ui::hbox(8, &[]);
        let (reveal_btn, reveal_lbl) = named_button("查看密码", "eye", &[]);
        reveal_btn.set_hexpand(true);
        reveal_btn.set_tooltip_text(Some("查看或隐藏已保存密码"));
        let copy_btn = ui::icon_button("copy", "复制已显示的密码", &[]);
        saved_btns.append(&reveal_btn);
        saved_btns.append(&copy_btn);
        saved_card.append(&saved_btns);
        let secret_rev = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ui::duration::REVEAL)
            .build();
        let saved_pass = gtk::Entry::builder()
            .editable(false)
            .hexpand(true)
            .tooltip_text("临时显示的已保存密码")
            .build();
        saved_pass.add_css_class("field-muted");
        secret_rev.set_child(Some(&saved_pass));
        saved_card.append(&secret_rev);
        body.append(&saved_card);

        let op_warning = ui::paragraph("", &["warning"]);
        ui::set_visible(&op_warning, false);
        body.append(&op_warning);

        let view = Rc::new(Self {
            ctx,
            widget: root,
            shown: Cell::new(false),
            generation: Cell::new(0),
            reveal_gen: Cell::new(0),
            secret_copied: RefCell::new(String::new()),
            last_feedback: Cell::new(0),
            current: RefCell::new(SystemSnapshot::default()),
            initialized: Cell::new(false),
            editing: Cell::new(false),
            setting_fields: Cell::new(false),
            desired_band: RefCell::new("bg".to_string()),
            intent: RefCell::new(None),
            preparing: Cell::new(false),
            owned_path: RefCell::new(None),
            operation: RefCell::new(None),
            secret_visible: Cell::new(false),
            revealing: Cell::new(false),
            secret_timer: RefCell::new(None),
            op_timer: RefCell::new(None),
            refresh_btn,
            status_card,
            status_lbl,
            network_name,
            actual_band,
            iface_val,
            gateway_val,
            clients_row,
            clients_val,
            power_btn,
            power_lbl,
            status_error,
            ssid_entry,
            pass_entry,
            band24,
            band5,
            pending_lbl,
            apply_btn,
            reset_btn,
            confirm_rev,
            confirm_title,
            confirm_desc,
            cancel_btn,
            accept_btn,
            accept_lbl,
            reveal_btn,
            reveal_lbl,
            copy_btn,
            secret_rev,
            saved_pass,
            op_warning,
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
            view.power_btn.connect_clicked(move |_| {
                let kind = if v.current.borrow().hotspot.on == Some(true) {
                    "off"
                } else {
                    "on"
                };
                v.open_confirmation(kind);
            });
        }
        {
            let v = Rc::clone(&view);
            view.apply_btn.connect_clicked(move |_| v.open_confirmation("apply"));
        }
        {
            let v = Rc::clone(&view);
            view.reset_btn.connect_clicked(move |_| v.reset_fields());
        }
        {
            let v = Rc::clone(&view);
            view.cancel_btn.connect_clicked(move |_| v.cancel_confirmation());
        }
        {
            let v = Rc::clone(&view);
            view.accept_btn.connect_clicked(move |_| v.submit_confirmation());
        }
        {
            let v = Rc::clone(&view);
            view.reveal_btn.connect_clicked(move |_| v.toggle_secret());
        }
        {
            let v = Rc::clone(&view);
            view.copy_btn.connect_clicked(move |_| {
                if !v.shown.get() || !v.secret_visible.get() {
                    return;
                }
                let text = v.saved_pass.text().to_string();
                if v.ctx.copy(&text) {
                    *v.secret_copied.borrow_mut() = text;
                    v.ctx.toast("密码已复制到剪贴板", false);
                } else {
                    v.ctx.toast("未能复制密码", true);
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.ssid_entry.connect_changed(move |_| {
                if !v.setting_fields.get() {
                    v.editing.set(true);
                    v.update_controls();
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.pass_entry.connect_changed(move |_| {
                if !v.setting_fields.get() {
                    v.editing.set(true);
                    v.update_controls();
                }
            });
        }
        for (btn, val) in [(&view.band24, "bg"), (&view.band5, "a")] {
            let v = Rc::clone(&view);
            let band = val.to_string();
            btn.connect_toggled(move |b| {
                if !v.setting_fields.get() && b.is_active() {
                    *v.desired_band.borrow_mut() = band.clone();
                    v.editing.set(true);
                    v.update_controls();
                }
            });
        }

        view.update_controls();
        view
    }

    fn baseline_ssid(&self) -> String {
        let cur = self.current.borrow();
        if cur.hotspot.desired_ssid_known {
            return cur.hotspot.ssid.clone();
        }
        let def = self.ctx.state().config.hotspot_default_ssid;
        if !def.is_empty() {
            def
        } else {
            cur.hotspot.ssid.clone()
        }
    }

    fn baseline_band(&self) -> String {
        let cur = self.current.borrow();
        let backend = if cur.hotspot.desired_band == "a" { "a" } else { "bg" };
        if cur.hotspot.desired_band_known {
            return backend.to_string();
        }
        let def = self.ctx.state().config.hotspot_default_band;
        if def == "a" || def == "bg" {
            def
        } else {
            backend.to_string()
        }
    }

    fn is_busy(&self) -> bool {
        self.current.borrow().hotspot.busy || self.preparing.get() || self.operation.borrow().is_some()
    }

    fn has_changes(&self) -> bool {
        self.ssid_entry.text().as_str() != self.baseline_ssid()
            || *self.desired_band.borrow() != self.baseline_band()
            || !self.pass_entry.text().is_empty()
    }

    fn discard(&self, path: &str) {
        if path.is_empty() {
            return;
        }
        self.ctx.run_helper(&["discard-request", path], 5000, |_| {});
    }

    fn clear_secret(&self) {
        self.reveal_gen.set(self.reveal_gen.get().wrapping_add(1));
        self.revealing.set(false);
        self.secret_visible.set(false);
        if let Some(id) = self.secret_timer.borrow_mut().take() {
            id.remove();
        }
        let copied = std::mem::take(&mut *self.secret_copied.borrow_mut());
        if !copied.is_empty() {
            self.ctx.clear_clipboard(&copied);
        }
        self.saved_pass.set_text("");
        self.secret_rev.set_reveal_child(false);
        self.update_controls();
    }

    fn reset_fields(&self) {
        if self.is_busy() {
            return;
        }
        self.setting_fields.set(true);
        let name = self.baseline_ssid();
        if self.ssid_entry.text().as_str() != name {
            self.ssid_entry.set_text(&name);
        }
        if !self.pass_entry.text().is_empty() {
            self.pass_entry.set_text("");
        }
        let band = self.baseline_band();
        *self.desired_band.borrow_mut() = band.clone();
        self.band24.set_active(band == "bg");
        self.band5.set_active(band == "a");
        self.setting_fields.set(false);
        self.initialized.set(true);
        self.editing.set(false);
        self.update_controls();
    }

    fn validate_fields(&self) -> bool {
        let name = self.ssid_entry.text();
        let name_s = name.as_str();
        if name_s.is_empty()
            || name_s.len() > 32
            || name_s.bytes().any(|b| b < 0x20 || b == 0x7f)
        {
            self.ctx
                .toast("热点名称须为 1–32 个 UTF-8 字节，不能含换行", true);
            return false;
        }
        let secret = self.pass_entry.text();
        let sec = secret.as_str();
        if !sec.is_empty() {
            let ascii_ok = (8..=63).contains(&sec.len()) && sec.bytes().all(|b| (0x20..=0x7e).contains(&b));
            let hex_ok = sec.len() == 64 && sec.bytes().all(|b| b.is_ascii_hexdigit());
            if !ascii_ok && !hex_ok {
                self.ctx
                    .toast("密码须为 8–63 个可打印 ASCII 字符，或 64 位十六进制密钥", true);
                return false;
            }
        }
        true
    }

    fn state_allows(&self, kind: &str) -> bool {
        let cur = self.current.borrow();
        if !cur.hotspot.available || cur.hotspot.busy {
            return false;
        }
        if kind == "on" {
            cur.hotspot.on == Some(false)
        } else {
            cur.hotspot.on == Some(true)
        }
    }

    fn open_confirmation(&self, kind: &str) {
        if !self.shown.get() || self.is_busy() || !self.state_allows(kind) {
            return;
        }
        if kind != "off" && !self.validate_fields() {
            return;
        }
        self.clear_secret();
        *self.intent.borrow_mut() = Some(kind.to_string());
        ui::set_label(
            &self.confirm_title,
            match kind {
                "off" => "关闭热点？",
                "apply" => "应用并重启热点？",
                _ => "开启热点？",
            },
        );
        ui::set_label(
            &self.confirm_desc,
            match kind {
                "off" => "已连接的设备会断开，随后尝试恢复原 Wi-Fi；可能需要重新认证。",
                "apply" => "正在使用热点的设备会短暂断开。更改频段或名称后，需要重新连接。",
                _ => "这会断开当前 Wi-Fi；有线连接不受影响。关闭热点后会尝试恢复原 Wi-Fi。",
            },
        );
        ui::set_label(
            &self.accept_lbl,
            match kind {
                "off" => "关闭热点",
                "apply" => "确认应用",
                _ => "确认开启",
            },
        );
        ui::set_class(&self.accept_btn, "danger", kind == "off");
        ui::set_class(&self.accept_btn, "primary", kind != "off");
        self.confirm_rev.set_reveal_child(true);
        self.update_controls();
    }

    fn cancel_confirmation(&self) {
        *self.intent.borrow_mut() = None;
        self.confirm_rev.set_reveal_child(false);
        self.update_controls();
    }

    fn begin_operation(self: &Rc<Self>, kind: &str, path: Option<&str>) {
        let fb_at = self
            .ctx
            .state()
            .feedback
            .map(|f| f.sequence)
            .unwrap_or_else(|| self.last_feedback.get());
        let saw_busy = self.current.borrow().hotspot.busy;
        *self.operation.borrow_mut() = Some(PendingOp {
            kind: kind.to_string(),
            saw_busy,
            feedback_at: fb_at,
        });
        if let Some(old) = self.op_timer.borrow_mut().take() {
            old.remove();
        }
        let v = Rc::clone(self);
        *self.op_timer.borrow_mut() = Some(glib::timeout_add_local_once(
            Duration::from_secs(65),
            move || {
                v.op_timer.borrow_mut().take();
                *v.operation.borrow_mut() = None;
                v.pass_entry.set_text("");
                v.clear_secret();
                if v.shown.get() {
                    v.ctx.send_empty("refresh");
                    v.ctx.toast("尚未确认操作结果，请检查状态；不会自动重试", true);
                }
                v.update_controls();
            },
        ));
        let mut map = Map::new();
        map.insert("kind".into(), json!(kind));
        if let Some(p) = path {
            map.insert("path".into(), json!(p));
        }
        if self.ctx.send("hotspot", map) {
            *self.owned_path.borrow_mut() = None;
            let msg = match kind {
                "off" => "正在关闭热点…",
                "apply" => "正在应用设置…",
                _ => "正在开启热点…",
            };
            self.ctx.toast(msg, false);
        } else {
            if let Some(old) = self.op_timer.borrow_mut().take() {
                old.remove();
            }
            *self.operation.borrow_mut() = None;
            if let Some(owned) = self.owned_path.borrow_mut().take() {
                self.discard(&owned);
            }
            self.pass_entry.set_text("");
            self.ctx.toast("无法确认请求已发送，请刷新状态", true);
        }
        self.update_controls();
    }

    fn submit_confirmation(self: &Rc<Self>) {
        let Some(kind) = self.intent.borrow().clone() else {
            return;
        };
        if !self.shown.get() || self.is_busy() {
            return;
        }
        if !self.state_allows(&kind) {
            self.cancel_confirmation();
            self.ctx.toast("热点状态已变化，请刷新后重新确认", true);
            return;
        }
        if kind != "off" && !self.validate_fields() {
            return;
        }
        self.cancel_confirmation();
        if kind == "off" {
            self.begin_operation(&kind, None);
            return;
        }
        self.preparing.set(true);
        let mine = self.generation.get();
        self.update_controls();
        let v = Rc::clone(self);
        self.ctx.run_helper(&["prepare-request"], 5000, move |result| {
            let path = result
                .get("ok")
                .and_then(|x| x.as_bool())
                .filter(|x| *x)
                .and_then(|_| result.get("path"))
                .and_then(|x| x.as_str())
                .map(str::to_string);
            if !v.shown.get() || v.generation.get() != mine {
                if let Some(p) = path {
                    v.discard(&p);
                }
                return;
            }
            let Some(path) = path else {
                v.preparing.set(false);
                v.pass_entry.set_text("");
                v.update_controls();
                v.ctx.toast("无法创建私有请求，未执行热点操作", true);
                return;
            };
            *v.owned_path.borrow_mut() = Some(path.clone());
            if !v.state_allows(&kind) {
                v.discard(&path);
                *v.owned_path.borrow_mut() = None;
                v.preparing.set(false);
                v.pass_entry.set_text("");
                v.update_controls();
                v.ctx.toast("热点状态已变化，请重新确认", true);
                return;
            }
            let payload = json!({
                "ssid": v.ssid_entry.text().as_str(),
                "password": v.pass_entry.text().as_str(),
                "band": v.desired_band.borrow().as_str(),
            });
            let written = write_private_request(&path, &payload);
            v.preparing.set(false);
            if !written {
                v.discard(&path);
                *v.owned_path.borrow_mut() = None;
                v.pass_entry.set_text("");
                v.update_controls();
                v.ctx.toast("无法安全写入请求，未执行热点操作", true);
                return;
            }
            v.begin_operation(&kind, Some(&path));
        });
    }

    fn toggle_secret(self: &Rc<Self>) {
        if !self.shown.get() {
            return;
        }
        if self.secret_visible.get() || self.revealing.get() {
            self.clear_secret();
            return;
        }
        if self.is_busy() || self.intent.borrow().is_some() {
            return;
        }
        let mine = self.generation.get();
        let rev_mine = self.reveal_gen.get().wrapping_add(1);
        self.reveal_gen.set(rev_mine);
        self.revealing.set(true);
        self.update_controls();
        let v = Rc::clone(self);
        self.ctx.run_helper(&["reveal"], 5000, move |result| {
            if !v.shown.get() || v.generation.get() != mine || v.reveal_gen.get() != rev_mine {
                return;
            }
            v.revealing.set(false);
            let pw = result
                .get("ok")
                .and_then(|x| x.as_bool())
                .filter(|x| *x)
                .and_then(|_| result.get("password"))
                .and_then(|x| x.as_str())
                .filter(|s| !s.is_empty());
            let Some(pw) = pw else {
                v.clear_secret();
                v.ctx.toast("尚无可安全读取的已保存密码，请先开启热点", true);
                return;
            };
            v.saved_pass.set_text(pw);
            v.secret_visible.set(true);
            v.secret_rev.set_reveal_child(true);
            if let Some(old) = v.secret_timer.borrow_mut().take() {
                old.remove();
            }
            let v_t = Rc::clone(&v);
            *v.secret_timer.borrow_mut() = Some(glib::timeout_add_local_once(
                Duration::from_secs(30),
                move || {
                    v_t.secret_timer.borrow_mut().take();
                    v_t.clear_secret();
                },
            ));
            v.update_controls();
        });
    }

    fn update_controls(&self) {
        let cur = self.current.borrow();
        let h = &cur.hotspot;
        let in_flight = self.is_busy();
        let has_intent = self.intent.borrow().is_some();
        let known = h.on.is_some();
        let shown = self.shown.get();
        ui::set_sensitive(&self.power_btn, shown && !in_flight && !has_intent && known && h.available);
        ui::set_label(
            &self.power_lbl,
            if in_flight {
                "正在处理…"
            } else if h.on == Some(true) {
                "关闭热点"
            } else {
                "开启热点"
            },
        );
        ui::set_class(&self.power_btn, "danger", h.on == Some(true));
        ui::set_class(&self.power_btn, "primary", h.on != Some(true));
        ui::set_sensitive(&self.refresh_btn, shown && !in_flight);
        let can_form = !in_flight && !has_intent;
        ui::set_sensitive(&self.ssid_entry, can_form);
        ui::set_sensitive(&self.pass_entry, can_form);
        ui::set_sensitive(&self.band24, can_form);
        ui::set_sensitive(&self.band5, can_form);
        ui::set_sensitive(&self.reset_btn, can_form);
        let on_now = h.on == Some(true);
        let avail = h.available;
        let pending_flag = h.pending == Some(true);
        drop(cur);

        let dirty = self.has_changes();
        ui::set_visible(&self.apply_btn, on_now);
        ui::set_sensitive(&self.apply_btn, shown && can_form && avail && dirty);
        let intent_allowed = self
            .intent
            .borrow()
            .as_deref()
            .is_some_and(|k| self.state_allows(k));
        ui::set_sensitive(&self.accept_btn, shown && intent_allowed && !in_flight);
        ui::set_sensitive(&self.cancel_btn, !self.preparing.get());
        ui::set_sensitive(&self.reveal_btn, shown && can_form);
        ui::set_sensitive(&self.copy_btn, shown && self.secret_visible.get() && can_form);
        ui::set_label(
            &self.reveal_lbl,
            if self.secret_visible.get() {
                "隐藏密码"
            } else if self.revealing.get() {
                "取消读取"
            } else {
                "查看密码"
            },
        );
        let pending_text = if dirty || pending_flag {
            if on_now {
                "有修改尚未应用；应用时会重启热点。"
            } else {
                "这些设置将在开启热点时使用。"
            }
        } else {
            ""
        };
        ui::set_label(&self.pending_lbl, pending_text);
        ui::set_visible(&self.pending_lbl, !pending_text.is_empty());
    }
}

impl View for Rc<HotspotView> {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn update(&self, state: &AppState) {
        *self.current.borrow_mut() = state.system.clone();
        if let Some(fb) = &state.feedback {
            self.last_feedback.set(fb.sequence);
        }
        if state.system.hotspot.busy && (self.secret_visible.get() || self.revealing.get()) {
            self.clear_secret();
        }
        let op_done = {
            let mut op = self.operation.borrow_mut();
            if let Some(pending) = op.as_mut() {
                if state.system.hotspot.busy {
                    pending.saw_busy = true;
                }
                let fb_fin = state.feedback.as_ref().is_some_and(|fb| {
                    let same_action = fb
                        .hotspot_action
                        .as_deref()
                        .is_none_or(|a| a == pending.kind);
                    fb.scope == "hotspot" && same_action && fb.sequence > pending.feedback_at
                });
                if fb_fin || (pending.saw_busy && !state.system.hotspot.busy) {
                    *op = None;
                    true
                } else {
                    false
                }
            } else {
                false
            }
        };
        if op_done {
            if let Some(id) = self.op_timer.borrow_mut().take() {
                id.remove();
            }
            if state.feedback.as_ref().is_none_or(|f| f.ok) {
                self.pass_entry.set_text("");
                self.clear_secret();
            }
        }
        if (!self.initialized.get() || !self.editing.get())
            && !self.is_busy()
            && self.intent.borrow().is_none()
            && !state.system.hotspot.ssid.is_empty()
        {
            self.reset_fields();
        }
        if self.initialized.get() && !self.has_changes() {
            self.editing.set(false);
        }
        let h = &state.system.hotspot;
        let status_text = if self.is_busy() {
            "正在处理热点操作"
        } else if h.on == Some(true) {
            "热点已开启"
        } else if h.on == Some(false) {
            "热点已关闭"
        } else if state.system.loading {
            "正在读取热点状态…"
        } else {
            "暂时无法确认状态"
        };
        ui::set_label(&self.status_lbl, status_text);
        ui::set_class(&self.status_card, "hotspot-active", h.on == Some(true));
        let ssid_disp = clean_text(&h.ssid, 160);
        ui::set_label(
            &self.network_name,
            if !ssid_disp.is_empty() {
                &ssid_disp
            } else if state.system.loading {
                "正在获取网络信息…"
            } else {
                "尚未设置热点名称"
            },
        );
        ui::set_label(
            &self.actual_band,
            if h.on == Some(true) {
                match h.band.as_deref() {
                    Some("a") => "5 GHz",
                    Some("bg") => "2.4 GHz",
                    _ => "未知",
                }
            } else {
                "—"
            },
        );
        let iface = clean_text(&h.iface, 64);
        let gw = clean_text(&h.gateway, 64);
        ui::set_label(&self.iface_val, if iface.is_empty() { "—" } else { &iface });
        ui::set_label(&self.gateway_val, if gw.is_empty() { "—" } else { &gw });
        let count_ok = h.clients.is_some_and(|c| c >= 0);
        ui::set_visible(&self.clients_row, h.on == Some(true) && count_ok);
        if let Some(c) = h.clients.filter(|c| *c >= 0) {
            ui::set_label(&self.clients_val, &format!("{c} 台"));
        }
        let err = h.error.as_deref().map(|s| clean_text(s, 300)).unwrap_or_default();
        ui::set_label(&self.status_error, &err);
        ui::set_visible(&self.status_error, !err.is_empty());

        let mut seen = HashSet::new();
        let mut warns = Vec::new();
        for item in [h.warning.as_deref(), h.operation_warning.as_deref()] {
            if let Some(raw) = item {
                let c = clean_text(raw, 400);
                if !c.is_empty() && seen.insert(c.clone()) {
                    warns.push(c);
                }
            }
        }
        let joined = warns.join("\n");
        ui::set_label(&self.op_warning, &joined);
        ui::set_visible(&self.op_warning, !joined.is_empty());

        let dur = ui::motion_ms(
            state.preferences.reduced_motion || state.config.reduced_motion,
            "reveal",
        );
        self.confirm_rev.set_transition_duration(dur);
        self.secret_rev.set_transition_duration(dur);
        if self
            .intent
            .borrow()
            .as_deref()
            .is_some_and(|k| !self.state_allows(k))
        {
            self.cancel_confirmation();
        }
        self.update_controls();
    }

    fn on_show(&self) {
        self.shown.set(true);
        self.update_controls();
        self.ctx.send_empty("refresh");
    }

    fn on_hide(&self) {
        self.shown.set(false);
        self.generation.set(self.generation.get().wrapping_add(1));
        self.preparing.set(false);
        *self.intent.borrow_mut() = None;
        *self.operation.borrow_mut() = None;
        if let Some(id) = self.op_timer.borrow_mut().take() {
            id.remove();
        }
        self.confirm_rev.set_reveal_child(false);
        if let Some(p) = self.owned_path.borrow_mut().take() {
            self.discard(&p);
        }
        self.pass_entry.set_text("");
        self.clear_secret();
        self.update_controls();
    }

    fn handle_escape(&self) -> bool {
        if self.preparing.get() {
            self.generation.set(self.generation.get().wrapping_add(1));
            self.preparing.set(false);
            if let Some(p) = self.owned_path.borrow_mut().take() {
                self.discard(&p);
            }
            self.pass_entry.set_text("");
            self.update_controls();
            return true;
        }
        if self.intent.borrow().is_some() {
            self.cancel_confirmation();
            return true;
        }
        if self.secret_visible.get() || self.revealing.get() {
            self.clear_secret();
            return true;
        }
        if !self.pass_entry.text().is_empty() {
            self.pass_entry.set_text("");
            return true;
        }
        false
    }
}
