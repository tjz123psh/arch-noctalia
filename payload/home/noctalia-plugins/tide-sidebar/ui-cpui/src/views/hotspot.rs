use std::time::{Duration, Instant};

use cpui::{IconName, Ui};
use serde_json::{Map, Value, json};

use crate::bridge::write_private_request;
use crate::palette::Palette;
use crate::state::{AppState, clean_text};
use crate::views::{
    HelperTag, ViewAction, action_chip, card, icon_button, mac_row, page_header, rise_dir,
    section_title,
};

struct PendingOp {
    kind: String,
    saw_busy: bool,
    feedback_at: i64,
    started: Instant,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Band {
    Bg,
    A,
}

impl Band {
    fn as_str(self) -> &'static str {
        match self {
            Band::Bg => "bg",
            Band::A => "a",
        }
    }

    fn from_str(s: &str) -> Self {
        if s == "a" { Band::A } else { Band::Bg }
    }
}

pub struct HotspotView {
    generation: u64,
    reveal_gen: u64,
    initialized: bool,
    editing: bool,
    ssid: String,
    password: String,
    desired_band: Band,
    intent: Option<String>,
    preparing: bool,
    owned_path: Option<String>,
    operation: Option<PendingOp>,
    revealing: bool,
    secret_value: Option<String>,
    secret_until: Option<Instant>,
    secret_copied: String,
    last_feedback_seq: i64,
    entered_at: Instant,
}

fn saved_hotspot_ssid(state: &AppState) -> String {
    let hs = &state.system.hotspot;
    if hs.desired_ssid_known && !hs.desired_ssid.is_empty() {
        hs.desired_ssid.clone()
    } else if !state.config.hotspot_default_ssid.is_empty() {
        state.config.hotspot_default_ssid.clone()
    } else if !hs.ssid.is_empty() {
        hs.ssid.clone()
    } else {
        String::new()
    }
}

impl HotspotView {
    pub fn new() -> Self {
        Self {
            generation: 0,
            reveal_gen: 0,
            initialized: false,
            editing: false,
            ssid: String::new(),
            password: String::new(),
            desired_band: Band::Bg,
            intent: None,
            preparing: false,
            owned_path: None,
            operation: None,
            revealing: false,
            secret_value: None,
            secret_until: None,
            secret_copied: String::new(),
            last_feedback_seq: 0,
            entered_at: Instant::now(),
        }
    }

    pub fn on_show(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn reset_anim(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn sync_state(&mut self, state: &AppState) {
        let hs = &state.system.hotspot;
        if !self.initialized && hs.available {
            self.initialized = true;
            self.ssid = saved_hotspot_ssid(state);
            self.desired_band = if hs.desired_band_known {
                Band::from_str(&hs.desired_band)
            } else {
                Band::from_str(&state.config.hotspot_default_band)
            };
        } else if !self.editing && hs.desired_ssid_known && !hs.desired_ssid.is_empty() {
            self.ssid = hs.desired_ssid.clone();
        }
        if !self.editing && hs.desired_band_known {
            self.desired_band = Band::from_str(&hs.desired_band);
        }

        if let Some(op) = self.operation.as_mut() {
            if hs.busy {
                op.saw_busy = true;
            }
            let fb_done = state
                .feedback
                .as_ref()
                .is_some_and(|fb| fb.scope == "hotspot" && fb.at > op.feedback_at);
            if fb_done || (op.saw_busy && !hs.busy) {
                self.operation = None;
                self.owned_path = None;
            }
        }

        if let Some(fb) = &state.feedback
            && fb.scope == "hotspot"
            && fb.sequence > self.last_feedback_seq
        {
            self.last_feedback_seq = fb.sequence;
        }
    }

    pub fn clear_secret(&mut self, actions: &mut Vec<ViewAction>) {
        self.reveal_gen = self.reveal_gen.wrapping_add(1);
        self.revealing = false;
        self.secret_value = None;
        self.secret_until = None;
        if !self.secret_copied.is_empty() {
            actions.push(ViewAction::ClearClipboardIfMatches(std::mem::take(
                &mut self.secret_copied,
            )));
        }
    }

    pub fn on_hide(&mut self, actions: &mut Vec<ViewAction>) {
        self.generation = self.generation.wrapping_add(1);
        self.intent = None;
        self.preparing = false;
        self.password.clear();
        if let Some(path) = self.owned_path.take() {
            actions.push(ViewAction::Helper {
                args: vec!["discard-request".into(), path],
                timeout_ms: 5000,
                tag: HelperTag::Discard,
            });
        }
        self.clear_secret(actions);
    }

    pub fn handle_escape(&mut self, actions: &mut Vec<ViewAction>) -> bool {
        if self.intent.is_some() {
            self.intent = None;
            self.password.clear();
            return true;
        }
        if self.secret_value.is_some() {
            self.clear_secret(actions);
            return true;
        }
        false
    }

    pub fn next_wake(&self) -> Option<Duration> {
        let now = Instant::now();
        let mut best: Option<Duration> = None;
        if let Some(until) = self.secret_until
            && until > now
        {
            let d = until.saturating_duration_since(now);
            best = Some(best.map_or(d, |b| b.min(d)));
        }
        if let Some(op) = &self.operation {
            let timeout = op.started + Duration::from_secs(20);
            if timeout > now {
                let d = timeout.saturating_duration_since(now);
                best = Some(best.map_or(d, |b| b.min(d)));
            }
        }
        best
    }

    fn is_busy(&self, state: &AppState) -> bool {
        state.system.hotspot.busy || self.preparing || self.operation.is_some()
    }

    fn state_allows(&self, state: &AppState, kind: &str) -> bool {
        let hs = &state.system.hotspot;
        if !hs.available || hs.busy {
            return false;
        }
        match kind {
            "start" => hs.on != Some(true),
            "stop" => hs.on == Some(true),
            "apply" => true,
            _ => false,
        }
    }

    pub fn handle_helper_result(
        &mut self,
        tag: HelperTag,
        result: Value,
        state: &AppState,
        actions: &mut Vec<ViewAction>,
    ) {
        match tag {
            HelperTag::HotspotPrepare { kind, epoch } => {
                if epoch != self.generation {
                    if let Some(p) = result.get("path").and_then(Value::as_str) {
                        actions.push(ViewAction::Helper {
                            args: vec!["discard-request".into(), p.to_string()],
                            timeout_ms: 5000,
                            tag: HelperTag::Discard,
                        });
                    }
                    return;
                }
                self.preparing = false;
                let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
                let Some(path) = result
                    .get("path")
                    .and_then(Value::as_str)
                    .filter(|s| ok && !s.is_empty())
                    .map(str::to_string)
                else {
                    self.password.clear();
                    actions.push(ViewAction::Toast {
                        message: result
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("无法准备热点请求")
                            .to_string(),
                        is_error: true,
                    });
                    return;
                };
                if !self.state_allows(state, &kind) {
                    actions.push(ViewAction::Helper {
                        args: vec!["discard-request".into(), path],
                        timeout_ms: 5000,
                        tag: HelperTag::Discard,
                    });
                    self.password.clear();
                    actions.push(ViewAction::Toast {
                        message: "热点状态已变化，请重新确认".into(),
                        is_error: true,
                    });
                    return;
                }
                let payload = json!({
                    "ssid": self.ssid,
                    "password": self.password,
                    "band": self.desired_band.as_str(),
                });
                let written = write_private_request(&path, &payload);
                self.password.clear();
                if !written {
                    actions.push(ViewAction::Helper {
                        args: vec!["discard-request".into(), path],
                        timeout_ms: 5000,
                        tag: HelperTag::Discard,
                    });
                    actions.push(ViewAction::Toast {
                        message: "无法安全写入请求，未执行热点操作".into(),
                        is_error: true,
                    });
                    return;
                }
                self.owned_path = Some(path.clone());
                self.begin_operation(&kind, Some(&path), state, actions);
            }
            HelperTag::HotspotReveal { epoch, rev_epoch } => {
                if epoch != self.generation || rev_epoch != self.reveal_gen {
                    return;
                }
                self.revealing = false;
                let ok = result.get("ok").and_then(Value::as_bool).unwrap_or(false);
                if ok && let Some(pw) = result.get("password").and_then(Value::as_str) {
                    self.secret_value = Some(pw.to_string());
                    self.secret_until = Some(Instant::now() + Duration::from_secs(30));
                } else {
                    actions.push(ViewAction::Toast {
                        message: result
                            .get("message")
                            .and_then(Value::as_str)
                            .unwrap_or("无法读取已保存密码")
                            .to_string(),
                        is_error: true,
                    });
                }
            }
            HelperTag::Discard => {}
        }
    }

    fn begin_operation(
        &mut self,
        kind: &str,
        path: Option<&str>,
        state: &AppState,
        actions: &mut Vec<ViewAction>,
    ) {
        let mut map = Map::new();
        map.insert("kind".into(), json!(kind));
        if let Some(p) = path {
            map.insert("path".into(), json!(p));
        }
        self.operation = Some(PendingOp {
            kind: kind.to_string(),
            saw_busy: state.system.hotspot.busy,
            feedback_at: state.feedback.as_ref().map(|f| f.at).unwrap_or(0),
            started: Instant::now(),
        });
        actions.push(ViewAction::Send {
            action: "hotspot".into(),
            values: map,
        });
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
        let now = Instant::now();
        if let Some(until) = self.secret_until
            && now >= until
        {
            self.clear_secret(actions);
        }
        if let Some(op) = &self.operation
            && now.saturating_duration_since(op.started) >= Duration::from_secs(20)
        {
            let _ = op.kind.as_str();
            self.operation = None;
            self.owned_path = None;
        }

        let ms = self.entered_at.elapsed().as_secs_f32() * 1000.0;
        let mut animating = false;
        let hs = &state.system.hotspot;
        let busy = self.is_busy(state);
        let is_on = hs.on == Some(true);

        let (hy, ho, ha) = rise_dir(ms, 0, slide_dir, reduced_motion);
        animating |= ha;
        ui.column()
            .w_fill()
            .offset(0.0, hy)
            .opacity(ho)
            .children(|ui| {
                page_header(pal, ui, "热点", |ui| {
                    if icon_button(ui, IconName::Refresh, "刷新热点状态", true) {
                        actions.push(ViewAction::Send {
                            action: "refresh".into(),
                            values: Map::new(),
                        });
                    }
                });
            });

        // 1. Status card (matching previews/hotspot.png)
        let (sy, so, sa) = rise_dir(ms, 1, slide_dir, reduced_motion);
        animating |= sa;
        ui.column()
            .w_fill()
            .offset(0.0, sy)
            .opacity(so)
            .children(|ui| {
                ui.column()
                    .w_fill()
                    .bg(pal.group)
                    .rounded(14)
                    .border(1, pal.border_strong)
                    .border_t(1, pal.highlight)
                    .children(|ui| {
                        ui.row().w_fill().px(14).py(12).gap(10).items_center().children(|ui| {
                            ui.icon(if is_on { IconName::Wifi } else { IconName::WifiOff })
                                .size(22)
                                .text_color(if is_on { pal.success } else { pal.accent });
                            ui.column().gap(2).w_fill().children(|ui| {
                                let status_text = if busy {
                                    "正在执行…"
                                } else if !hs.available {
                                    "热点不可用"
                                } else if is_on {
                                    "热点已开启"
                                } else {
                                    "热点已关闭"
                                };
                                ui.text(status_text)
                                    .text_size(14)
                                    .font_bold()
                                    .text_color(if is_on { pal.success } else { pal.fg });
                                let net_name = if !hs.ssid.is_empty() {
                                    clean_text(&hs.ssid, 64)
                                } else {
                                    "—".into()
                                };
                                ui.text(net_name).text_size(12).text_color(pal.fg_dim);
                            });
                        });

                        let band_txt = match hs.band.as_deref() {
                            Some("a") => "5 GHz",
                            Some("bg") => "2.4 GHz",
                            _ => "—",
                        };
                        let rows = [
                            ("实际频段", band_txt.to_string()),
                            (
                                "无线网卡",
                                if hs.iface.is_empty() {
                                    "—".into()
                                } else {
                                    clean_text(&hs.iface, 32)
                                },
                            ),
                            (
                                "热点网关",
                                if hs.gateway.is_empty() {
                                    "—".into()
                                } else {
                                    clean_text(&hs.gateway, 32)
                                },
                            ),
                        ];
                        for (k, v) in rows {
                            mac_row(pal, ui, true, 9, |ui| {
                                ui.text(k).text_size(12).text_color(pal.fg_dim);
                                ui.spacer();
                                ui.text(v)
                                    .text_size(12)
                                    .tabular_nums(true)
                                    .text_color(pal.fg);
                            });
                        }
                        if let Some(clients) = hs.clients {
                            mac_row(pal, ui, true, 9, |ui| {
                                ui.text("已连接设备").text_size(12).text_color(pal.fg_dim);
                                ui.spacer();
                                ui.text(format_args!("{clients} 台"))
                                    .text_size(12)
                                    .tabular_nums(true)
                                    .text_color(pal.accent);
                            });
                        }

                        ui.column().w_fill().p(12).gap(8).children(|ui| {
                            let power_label = if is_on { "关闭热点" } else { "开启热点" };
                            let pbtn = ui
                                .button(power_label)
                                .icon(IconName::Power)
                                .w_fill()
                                .disabled(busy || !hs.available);
                            let pclick = if is_on {
                                pbtn.danger().clicked()
                            } else {
                                pbtn.primary().clicked()
                            };
                            if pclick {
                                self.intent = Some(if is_on { "stop".into() } else { "start".into() });
                            }
                            if let Some(err) = hs.error.as_deref().filter(|s| !s.is_empty()) {
                                ui.text(err).text_size(11).text_color(pal.danger);
                            }
                            if let Some(warn) = hs.warning.as_deref().filter(|s| !s.is_empty()) {
                                ui.text(warn).text_size(11).text_color(pal.warning);
                            }
                        });
                    });
            });

        // 2. 热点设置 card — two-column label/input alignment matching previews/hotspot.png
        let (fy, fo, fa) = rise_dir(ms, 2, slide_dir, reduced_motion);
        animating |= fa;
        ui.column()
            .w_fill()
            .offset(0.0, fy)
            .opacity(fo)
            .children(|ui| {
                card(pal, ui, 14, 10, |ui| {
                    section_title(pal, ui, "热点设置");

                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        ui.column().w(60).children(|ui| {
                            ui.text("名称").text_size(12).text_color(pal.fg_dim);
                        });
                        ui.row()
                            .w_fill()
                            .px(6)
                            .py(2)
                            .bg(pal.field)
                            .rounded(10)
                            .border(1, pal.border)
                            .children(|ui| {
                                if ui
                                    .text_input(&mut self.ssid)
                                    .w_fill()
                                    .unframed()
                                    .disabled(busy)
                                    .placeholder("热点名称")
                                    .changed()
                                {
                                    self.editing = true;
                                }
                            });
                    });

                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        ui.column().w(60).children(|ui| {
                            ui.text("新密码").text_size(12).text_color(pal.fg_dim);
                        });
                        ui.row()
                            .w_fill()
                            .px(6)
                            .py(2)
                            .bg(pal.field)
                            .rounded(10)
                            .border(1, pal.border)
                            .children(|ui| {
                                if ui
                                    .text_input(&mut self.password)
                                    .w_fill()
                                    .unframed()
                                    .password()
                                    .revealable()
                                    .disabled(busy)
                                    .placeholder("留空沿用已保存密码")
                                    .changed()
                                {
                                    self.editing = true;
                                }
                            });
                    });

                    ui.row().w_fill().gap(10).items_center().children(|ui| {
                        ui.column().w(60).children(|ui| {
                            ui.text("频段").text_size(12).text_color(pal.fg_dim);
                        });
                        ui.row()
                            .w_fill()
                            .p(3)
                            .gap(3)
                            .bg(pal.field)
                            .rounded(10)
                            .border(1, pal.border)
                            .children(|ui| {
                                for (band, label) in [(Band::Bg, "2.4 GHz"), (Band::A, "5 GHz")] {
                                    let active = self.desired_band == band;
                                    if action_chip(
                                        ui,
                                        label,
                                        if active { pal.row_active } else { pal.field.alpha(0.0) },
                                        pal.field_hover,
                                        if active {
                                            pal.border_strong
                                        } else {
                                            pal.border.alpha(0.0)
                                        },
                                        if active { pal.fg } else { pal.fg_dim },
                                        8,
                                        28,
                                        true,
                                    ) && !busy
                                    {
                                        self.desired_band = band;
                                        self.editing = true;
                                    }
                                }
                            });
                    });

                    ui.row().w_fill().gap(8).children(|ui| {
                        if ui
                            .button("恢复已保存")
                            .icon(IconName::RotateCcw)
                            .small()
                            .disabled(busy)
                            .clicked()
                        {
                            self.editing = false;
                            self.password.clear();
                            let fallback_ssid = saved_hotspot_ssid(state);
                            if !fallback_ssid.is_empty() {
                                self.ssid = fallback_ssid;
                            }
                            self.desired_band = if hs.desired_band_known {
                                Band::from_str(&hs.desired_band)
                            } else {
                                Band::from_str(&state.config.hotspot_default_band)
                            };
                        }
                        ui.spacer();
                        if ui
                            .button("应用设置")
                            .small()
                            .disabled(busy || !hs.available)
                            .clicked()
                        {
                            self.intent = Some("apply".into());
                        }
                    });

                    if let Some(op_warn) = hs.operation_warning.as_deref().filter(|s| !s.is_empty()) {
                        ui.text(op_warn).text_size(11).text_color(pal.warning);
                    }
                });
            });

        // Inline confirmation card
        if let Some(kind) = self.intent.clone() {
            let (title, desc, btn_label) = match kind.as_str() {
                "stop" => ("确认关闭热点？", "当前已连接的设备将断开。", "确认关闭"),
                "start" => ("确认开启热点？", "将通过系统私有请求安全提交配置。", "确认开启"),
                _ => ("确认应用配置？", "若热点正在运行，可能会短暂重连。", "确认应用"),
            };
            card(pal, ui, 14, 8, |ui| {
                ui.text(title)
                    .text_size(13)
                    .font_bold()
                    .text_color(pal.fg);
                ui.text(desc).text_size(11).text_color(pal.fg_dim);
                ui.row().w_fill().gap(8).children(|ui| {
                    if ui.button("取消").ghost().w_fill().clicked() {
                        self.intent = None;
                    }
                    let abtn = ui.button(btn_label).w_fill();
                    let ok = if kind == "stop" {
                        abtn.danger().clicked()
                    } else {
                        abtn.primary().clicked()
                    };
                    if ok {
                        self.intent = None;
                        if kind == "stop" {
                            self.begin_operation("stop", None, state, actions);
                        } else {
                            self.preparing = true;
                            actions.push(ViewAction::Helper {
                                args: vec!["prepare-request".into()],
                                timeout_ms: 5000,
                                tag: HelperTag::HotspotPrepare {
                                    kind,
                                    epoch: self.generation,
                                },
                            });
                        }
                    }
                });
            });
        }

        // 3. 已保存密码 card (wide reveal button + right copy icon button)
        let (py, po, pa) = rise_dir(ms, 3, slide_dir, reduced_motion);
        animating |= pa;
        ui.column()
            .w_fill()
            .offset(0.0, py)
            .opacity(po)
            .children(|ui| {
                card(pal, ui, 14, 10, |ui| {
                    section_title(pal, ui, "已保存密码");
                    ui.row().w_fill().gap(8).items_center().children(|ui| {
                        let show_lbl = if self.secret_value.is_some() {
                            "隐藏密码"
                        } else if self.revealing {
                            "读取中…"
                        } else {
                            "查看密码"
                        };
                        if ui
                            .button(show_lbl)
                            .icon(if self.secret_value.is_some() {
                                IconName::EyeOff
                            } else {
                                IconName::Eye
                            })
                            .w_fill()
                            .disabled(busy || self.revealing)
                            .clicked()
                        {
                            if self.secret_value.is_some() {
                                self.clear_secret(actions);
                            } else {
                                self.reveal_gen = self.reveal_gen.wrapping_add(1);
                                self.revealing = true;
                                actions.push(ViewAction::Helper {
                                    args: vec!["reveal".into()],
                                    timeout_ms: 5000,
                                    tag: HelperTag::HotspotReveal {
                                        epoch: self.generation,
                                        rev_epoch: self.reveal_gen,
                                    },
                                });
                            }
                        }
                        if icon_button(ui, IconName::Copy, "复制密码（隐藏时自动清空）", false) {
                            if let Some(secret) = self.secret_value.clone() {
                                self.secret_copied = secret.clone();
                                actions.push(ViewAction::Copy(secret));
                                actions.push(ViewAction::Toast {
                                    message: "已复制热点密码".into(),
                                    is_error: false,
                                });
                            } else {
                                actions.push(ViewAction::Toast {
                                    message: "请先查看密码后再复制".into(),
                                    is_error: true,
                                });
                            }
                        }
                    });
                    if let Some(secret) = self.secret_value.clone() {
                        ui.row()
                            .w_fill()
                            .px(10)
                            .py(8)
                            .bg(pal.field)
                            .rounded(10)
                            .border(1, pal.border)
                            .children(|ui| {
                                ui.text(&secret)
                                    .text_size(13)
                                    .mono()
                                    .text_color(pal.fg);
                            });
                        ui.text("30 秒后或切走页面时自动隐藏并清除剪贴板")
                            .text_size(10)
                            .text_color(pal.fg_faint);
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
    fn saved_ssid_falls_back_when_desired_is_empty() {
        let mut state = AppState::default();
        state.system.hotspot.desired_ssid_known = true;
        state.system.hotspot.desired_ssid = String::new();
        state.system.hotspot.ssid = "tjzpsh".into();
        assert_eq!(saved_hotspot_ssid(&state), "tjzpsh");
    }
}
