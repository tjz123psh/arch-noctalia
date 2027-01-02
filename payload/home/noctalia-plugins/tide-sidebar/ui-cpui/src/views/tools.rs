use std::time::{Duration, Instant};

use cpui::{IconName, Rect, Sizing, Ui};
use serde_json::{Map, json};

use crate::palette::Palette;
use crate::state::{AppState, StopwatchModel, TimerModel, now_ms};
use crate::views::{ViewAction, action_chip, card, icon_button, page_header, rise_dir, section_title};

const MAX_DURATION_MS: i64 = (99 * 3600 + 59 * 60 + 59) * 1000;
const PREVIEW_DELAY_MS: u64 = 160;
const VISIBLE_STOPWATCH_LAPS: usize = 8;

const NUMBER_KEYS: [(&str, Option<&str>); 18] = [
    ("C", None),
    ("(", Some("(")),
    (")", Some(")")),
    ("7", Some("7")),
    ("8", Some("8")),
    ("9", Some("9")),
    ("4", Some("4")),
    ("5", Some("5")),
    ("6", Some("6")),
    ("1", Some("1")),
    ("2", Some("2")),
    ("3", Some("3")),
    ("0", Some("0")),
    (".", Some(".")),
    ("%", Some("%")),
    ("Ans", Some("Ans")),
    ("√", Some("sqrt(")),
    ("^", Some("^")),
];

const OP_KEYS: [(&str, Option<&str>); 6] = [
    ("⌫", None),
    ("÷", Some("÷")),
    ("×", Some("×")),
    ("−", Some("−")),
    ("+", Some("+")),
    ("=", None),
];

fn clock_text(duration_ms: i64) -> String {
    let seconds = (duration_ms as f64 / 1000.0).ceil().max(0.0) as i64;
    let h = seconds / 3600;
    let m = (seconds / 60) % 60;
    let s = seconds % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

fn stopwatch_text(elapsed_ms: i64) -> String {
    let cs = elapsed_ms.max(0) / 10;
    let secs = cs / 100;
    let hours = secs / 3600;
    if hours > 0 {
        format!("{hours:02}:{:02}:{:02}.{:02}", (secs / 60) % 60, secs % 60, cs % 100)
    } else {
        format!("{:02}:{:02}.{:02}", (secs / 60) % 60, secs % 60, cs % 100)
    }
}

pub fn parse_duration_fields(raw: [&str; 3]) -> (i64, [bool; 3], &'static str) {
    let mut invalid = [false; 3];
    let mut parts = [0i64; 3];
    for (i, text) in raw.iter().enumerate() {
        let t = text.trim();
        let valid_digits = t.len() <= 2 && t.bytes().all(|b| b.is_ascii_digit());
        if !valid_digits {
            invalid[i] = true;
            continue;
        }
        let val = if t.is_empty() {
            0
        } else {
            t.parse::<i64>().unwrap_or(999)
        };
        let max_v = if i == 0 { 99 } else { 59 };
        if val > max_v {
            invalid[i] = true;
        } else {
            parts[i] = val;
        }
    }
    if invalid.iter().any(|b| *b) {
        return (0, invalid, "小时填 0–99，分、秒填 0–59");
    }
    let ms = (parts[0] * 3600 + parts[1] * 60 + parts[2]) * 1000;
    if !(1000..=MAX_DURATION_MS).contains(&ms) {
        return (ms, invalid, "倒计时至少 1 秒，最长 99:59:59");
    }
    (ms, invalid, "")
}

fn live_timer_remaining(timer: &TimerModel) -> i64 {
    if timer.status == "running" {
        timer
            .deadline_ms
            .map(|d| (d - now_ms()).max(0))
            .unwrap_or(timer.remaining_ms)
    } else {
        timer.remaining_ms.max(0)
    }
}

fn live_stopwatch_elapsed(sw: &StopwatchModel) -> i64 {
    if sw.status == "running" {
        sw.started_at_ms
            .map(|s| sw.elapsed_ms.saturating_add((now_ms() - s).max(0)))
            .unwrap_or(sw.elapsed_ms)
    } else {
        sw.elapsed_ms.max(0)
    }
}

pub fn format_default_minutes(minutes: i32) -> (String, String, String) {
    let clamped = minutes.clamp(1, 99 * 60 + 59);
    (
        format!("{:02}", clamped / 60),
        format!("{:02}", clamped % 60),
        "00".into(),
    )
}

pub struct ToolsView {
    expression: String,
    expr_dirty: bool,
    preview_due: Option<Instant>,
    req_seq: u64,
    last_calc_req_id: String,
    history_open: bool,
    hours: String,
    minutes: String,
    seconds: String,
    timer_edited: bool,
    timer_defaults_applied: bool,
    timer_error: String,
    entered_at: Instant,
}

impl ToolsView {
    pub fn new() -> Self {
        Self {
            expression: String::new(),
            expr_dirty: false,
            preview_due: None,
            req_seq: 0,
            last_calc_req_id: String::new(),
            history_open: false,
            hours: "00".into(),
            minutes: "25".into(),
            seconds: "00".into(),
            timer_edited: false,
            timer_defaults_applied: false,
            timer_error: String::new(),
            entered_at: Instant::now(),
        }
    }

    pub fn on_show(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn reset_anim(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn sync_config(&mut self, state: &AppState) {
        if !self.timer_edited && !self.timer_defaults_applied {
            let (h, m, s) = format_default_minutes(state.config.timer_default_minutes);
            self.hours = h;
            self.minutes = m;
            self.seconds = s;
            self.timer_defaults_applied = true;
        }
    }

    pub fn sync_state(&mut self, state: &AppState) {
        if !self.expr_dirty && !state.calc.expression.is_empty() && self.expression.is_empty() {
            self.expression = state.calc.expression.clone();
        }
        if !state.calc.request_id.is_empty() {
            self.last_calc_req_id = state.calc.request_id.clone();
        }
    }

    pub fn next_wake(&self, state: &AppState) -> Option<Duration> {
        let mut best: Option<Duration> = None;
        if let Some(due) = self.preview_due {
            let d = due.saturating_duration_since(Instant::now());
            best = Some(best.map_or(d, |b| b.min(d)));
        }
        if state.stopwatch.stopwatch.status == "running" {
            let d = Duration::from_millis(50);
            best = Some(best.map_or(d, |b| b.min(d)));
        } else if state.timer.timer.status == "running" {
            let d = Duration::from_millis(250);
            best = Some(best.map_or(d, |b| b.min(d)));
        }
        best
    }

    fn send_calc(&mut self, commit: bool, actions: &mut Vec<ViewAction>) {
        self.req_seq = self.req_seq.wrapping_add(1);
        let req_id = format!("cpui-calc-{}", self.req_seq);
        let mut map = Map::new();
        map.insert("expression".into(), json!(self.expression));
        map.insert("commit".into(), json!(commit));
        map.insert("requestId".into(), json!(req_id));
        actions.push(ViewAction::Send {
            action: "calc-evaluate".into(),
            values: map,
        });
    }

    fn press_key(&mut self, label: &str, token: Option<&str>, actions: &mut Vec<ViewAction>) {
        match label {
            "=" => {
                if !self.expression.trim().is_empty() {
                    self.preview_due = None;
                    self.send_calc(true, actions);
                }
            }
            "⌫" => {
                self.expression.pop();
                self.expr_dirty = true;
                self.preview_due = Some(Instant::now() + Duration::from_millis(PREVIEW_DELAY_MS));
            }
            "C" => {
                self.expression.clear();
                self.expr_dirty = true;
                self.preview_due = None;
                self.send_calc(false, actions);
            }
            _ => {
                if let Some(tok) = token {
                    self.expression.push_str(tok);
                    self.expr_dirty = true;
                    self.preview_due =
                        Some(Instant::now() + Duration::from_millis(PREVIEW_DELAY_MS));
                }
            }
        }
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
        if let Some(due) = self.preview_due
            && Instant::now() >= due
        {
            self.preview_due = None;
            if !self.expression.trim().is_empty() {
                self.send_calc(false, actions);
            }
        }

        let ms = self.entered_at.elapsed().as_secs_f32() * 1000.0;
        let mut animating = false;

        let (hy, ho, ha) = rise_dir(ms, 0, slide_dir, reduced_motion);
        animating |= ha;
        ui.column()
            .w_fill()
            .offset(0.0, hy)
            .opacity(ho)
            .children(|ui| {
                page_header(pal, ui, "工具", |_| {});
            });

        // 1. 计算器 card (1:1 keypad layout matching previews/tools.png)
        let (cy, co, ca) = rise_dir(ms, 1, slide_dir, reduced_motion);
        animating |= ca;
        ui.column()
            .w_fill()
            .offset(0.0, cy)
            .opacity(co)
            .children(|ui| {
                card(pal, ui, 14, 10, |ui| {
                    ui.row().w_fill().items_center().children(|ui| {
                        section_title(pal, ui, "计算器");
                        ui.spacer();
                        if icon_button(ui, IconName::Copy, "复制结果", true)
                            && !state.calc.result.is_empty()
                        {
                            actions.push(ViewAction::Copy(state.calc.result.clone()));
                            actions.push(ViewAction::Toast {
                                message: "已复制计算结果".into(),
                                is_error: false,
                            });
                        }
                    });

                    // Expression + Result read pane
                    let inp = ui
                        .text_input(&mut self.expression)
                        .w_fill()
                        .unframed()
                        .mono()
                        .placeholder("输入算式，如 (12 + 3) × 4")
                        .response();
                    if inp.changed() {
                        self.expr_dirty = true;
                        self.preview_due =
                            Some(Instant::now() + Duration::from_millis(PREVIEW_DELAY_MS));
                    }
                    if inp.submitted() && !self.expression.trim().is_empty() {
                        self.preview_due = None;
                        self.send_calc(true, actions);
                    }

                    ui.row().w_fill().items_center().px(2).children(|ui| {
                        if !state.calc.error.is_empty() {
                            ui.text(&state.calc.error)
                                .text_size(11)
                                .text_color(pal.danger)
                                .truncate();
                        }
                        ui.spacer();
                        ui.text(if state.calc.result.is_empty() {
                            "0"
                        } else {
                            &state.calc.result
                        })
                        .text_size(22)
                        .font_bold()
                        .tabular_nums(true)
                        .text_color(if self.expression.is_empty() {
                            pal.fg_dim
                        } else {
                            pal.fg
                        });
                    });

                    // Keypad: 3x6 number/scientific grid + 1x6 operator column
                    let mut clicked_key: Option<(&str, Option<&str>)> = None;
                    ui.row().w_fill().gap(8).children(|ui| {
                        ui.column().w_fill().gap(6).children(|ui| {
                            for row_idx in 0..6 {
                                ui.row().w_fill().gap(6).children(|ui| {
                                    for col_idx in 0..3 {
                                        let (lbl, tok) = NUMBER_KEYS[row_idx * 3 + col_idx];
                                        let fg = if lbl == "Ans" {
                                            pal.accent
                                        } else {
                                            pal.fg
                                        };
                                        if action_chip(
                                            ui,
                                            lbl,
                                            pal.key_bg,
                                            pal.field_hover,
                                            pal.key_border,
                                            fg,
                                            10,
                                            34,
                                            true,
                                        ) {
                                            clicked_key = Some((lbl, tok));
                                        }
                                    }
                                });
                            }
                        });
                        ui.column().w(58).gap(6).children(|ui| {
                            for (lbl, tok) in OP_KEYS {
                                let is_eq = lbl == "=";
                                let bg = if is_eq { pal.accent } else { pal.op_bg };
                                let hover = if is_eq {
                                    pal.accent.alpha(0.85)
                                } else {
                                    pal.field_hover
                                };
                                let border = if is_eq { pal.accent } else { pal.key_border };
                                let fg = if is_eq { pal.accent_fg } else { pal.accent };
                                if action_chip(ui, lbl, bg, hover, border, fg, 10, 34, true) {
                                    clicked_key = Some((lbl, tok));
                                }
                            }
                        });
                    });
                    if let Some((lbl, tok)) = clicked_key {
                        self.press_key(lbl, tok, actions);
                    }

                    // Smooth animated collapsible history (cpui built-in reveal + arrow rotation)
                    let hist_label = if state.calc.history.is_empty() {
                        "历史记录".to_string()
                    } else {
                        format!("历史记录 ({})", state.calc.history.len())
                    };
                    let history_items = state.calc.history.clone();
                    let mut picked_expr: Option<String> = None;
                    ui.collapsible(hist_label)
                        .open(&mut self.history_open)
                        .children(|ui| {
                            if history_items.is_empty() {
                                ui.text("暂无计算历史")
                                    .text_size(11)
                                    .text_color(pal.fg_faint);
                            } else {
                                for (idx, item) in history_items.iter().take(8).enumerate() {
                                    let expr = item.expression.clone();
                                    let res = item.result.clone();
                                    ui.key(idx, |ui| {
                                        if action_chip(
                                            ui,
                                            &format!("{expr} = {res}"),
                                            pal.field,
                                            pal.field_hover,
                                            pal.border,
                                            pal.fg,
                                            8,
                                            28,
                                            true,
                                        ) {
                                            picked_expr = Some(expr);
                                        }
                                    });
                                }
                            }
                        });
                    if let Some(expr) = picked_expr {
                        self.expression = expr;
                        self.expr_dirty = true;
                        self.send_calc(false, actions);
                    }
                });
            });

        // 2. 倒计时 card (matching previews/tools.png)
        let (ty, to, ta) = rise_dir(ms, 2, slide_dir, reduced_motion);
        animating |= ta;
        let timer = &state.timer.timer;
        let rem = live_timer_remaining(timer);
        let dur = timer.duration_ms.max(1);
        let progress = (rem as f32 / dur as f32).clamp(0.0, 1.0);
        let status_label = match timer.status.as_str() {
            "running" => "运行中",
            "paused" => "已暂停",
            "finished" => "已完成",
            _ => "未开始",
        };
        ui.column()
            .w_fill()
            .offset(0.0, ty)
            .opacity(to)
            .children(|ui| {
                card(pal, ui, 14, 10, |ui| {
                    ui.row().w_fill().items_center().children(|ui| {
                        section_title(pal, ui, "倒计时");
                        ui.spacer();
                        ui.text(status_label)
                            .text_size(11)
                            .text_color(if timer.status == "running" {
                                pal.accent
                            } else if timer.status == "finished" {
                                pal.success
                            } else {
                                pal.fg_dim
                            });
                    });

                    ui.column()
                        .w_fill()
                        .pt(2)
                        .items_center()
                        .gap(8)
                        .children(|ui| {
                            ui.text(clock_text(rem))
                                .text_size(34)
                                .font_bold()
                                .tabular_nums(true)
                                .text_color(if timer.status == "finished" {
                                    pal.success
                                } else {
                                    pal.fg
                                });
                            let accent = pal.accent;
                            let track = pal.field;
                            ui.canvas(Sizing::FILL, 5).paint(move |p| {
                                let (w, h) = p.size();
                                p.rounded(Rect::new(0.0, 0.0, w, h), 2.5, track);
                                if progress > 0.0 {
                                    p.rounded(Rect::new(0.0, 0.0, w * progress, h), 2.5, accent);
                                }
                            });
                        });

                    // 3-column 时 / 分 / 秒 rounded boxes
                    ui.row().w_fill().gap(8).children(|ui| {
                        for (caption, val) in [
                            ("时", &mut self.hours),
                            ("分", &mut self.minutes),
                            ("秒", &mut self.seconds),
                        ] {
                            ui.column().w_fill().items_center().gap(4).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .px(6)
                                    .py(2)
                                    .bg(pal.field)
                                    .rounded(10)
                                    .border(1, pal.border)
                                    .children(|ui| {
                                        if ui.text_input(val).w_fill().unframed().mono().changed() {
                                            self.timer_edited = true;
                                        }
                                    });
                                ui.text(caption).text_size(11).text_color(pal.fg_faint);
                            });
                        }
                    });
                    if !self.timer_error.is_empty() {
                        ui.text(&self.timer_error)
                            .text_size(11)
                            .text_color(pal.danger);
                    }

                    // Preset row (5 分 / 15 分 / 25 分 / 60 分)
                    let presets: Vec<i32> = if state.config.timer_presets.is_empty() {
                        vec![5, 15, 25, 60]
                    } else {
                        state.config.timer_presets.clone()
                    };
                    ui.row().w_fill().gap(6).children(|ui| {
                        for mins in presets.iter().take(4) {
                            if action_chip(
                                ui,
                                &format!("{mins} 分"),
                                pal.field,
                                pal.field_hover,
                                pal.border,
                                pal.fg,
                                8,
                                30,
                                true,
                            ) {
                                let ms = (*mins as i64).clamp(1, 5999) * 60_000;
                                let mut m = Map::new();
                                m.insert("durationMs".into(), json!(ms));
                                self.timer_error.clear();
                                actions.push(ViewAction::Send {
                                    action: "timer-start".into(),
                                    values: m,
                                });
                            }
                        }
                    });

                    // Timer primary + reset row
                    ui.row().w_fill().gap(8).children(|ui| {
                        match timer.status.as_str() {
                            "running" => {
                                if ui.button("暂停").icon(IconName::Pause).w_fill().clicked() {
                                    actions.push(ViewAction::Send {
                                        action: "timer-pause".into(),
                                        values: Map::new(),
                                    });
                                }
                            }
                            "paused" => {
                                if ui
                                    .button("继续")
                                    .icon(IconName::Play)
                                    .primary()
                                    .w_fill()
                                    .clicked()
                                {
                                    actions.push(ViewAction::Send {
                                        action: "timer-resume".into(),
                                        values: Map::new(),
                                    });
                                }
                            }
                            _ => {
                                if ui
                                    .button("开始")
                                    .icon(IconName::Play)
                                    .primary()
                                    .w_fill()
                                    .clicked()
                                {
                                    let (ms, _, err) = parse_duration_fields([
                                        &self.hours,
                                        &self.minutes,
                                        &self.seconds,
                                    ]);
                                    if err.is_empty() {
                                        self.timer_error.clear();
                                        let mut m = Map::new();
                                        m.insert("durationMs".into(), json!(ms));
                                        actions.push(ViewAction::Send {
                                            action: "timer-start".into(),
                                            values: m,
                                        });
                                    } else {
                                        self.timer_error = err.to_string();
                                    }
                                }
                            }
                        }
                        if ui.button("重置").icon(IconName::RotateCcw).w_fill().clicked() {
                            actions.push(ViewAction::Send {
                                action: "timer-reset".into(),
                                values: Map::new(),
                            });
                        }
                    });
                });
            });

        // 3. 秒表 card (matching previews/tools.png)
        let (sy, so, sa) = rise_dir(ms, 3, slide_dir, reduced_motion);
        animating |= sa;
        let sw = &state.stopwatch.stopwatch;
        let elapsed = live_stopwatch_elapsed(sw);
        let sw_running = sw.status == "running";
        ui.column()
            .w_fill()
            .offset(0.0, sy)
            .opacity(so)
            .children(|ui| {
                card(pal, ui, 14, 10, |ui| {
                    ui.row().w_fill().items_center().children(|ui| {
                        section_title(pal, ui, "秒表");
                        ui.spacer();
                        ui.text(if sw_running { "计时中" } else { "未开始" })
                            .text_size(11)
                            .text_color(if sw_running { pal.accent } else { pal.fg_dim });
                    });

                    ui.row()
                        .w_fill()
                        .justify_center()
                        .py(12)
                        .bg(pal.glass_read)
                        .rounded(12)
                        .border(1, pal.border)
                        .children(|ui| {
                            ui.text(stopwatch_text(elapsed))
                                .text_size(30)
                                .font_bold()
                                .tabular_nums(true)
                                .text_color(pal.fg);
                        });

                    ui.row().w_fill().gap(8).children(|ui| {
                        if sw_running {
                            if ui.button("暂停").icon(IconName::Pause).w_fill().clicked() {
                                actions.push(ViewAction::Send {
                                    action: "stopwatch-pause".into(),
                                    values: Map::new(),
                                });
                            }
                        } else if ui
                            .button("开始")
                            .icon(IconName::Play)
                            .outline()
                            .w_fill()
                            .clicked()
                        {
                            actions.push(ViewAction::Send {
                                action: "stopwatch-start".into(),
                                values: Map::new(),
                            });
                        }
                        if ui
                            .button("计次")
                            .w_fill()
                            .disabled(!sw_running && elapsed == 0)
                            .clicked()
                        {
                            actions.push(ViewAction::Send {
                                action: "stopwatch-lap".into(),
                                values: Map::new(),
                            });
                        }
                        if ui.button("重置").w_fill().clicked() {
                            actions.push(ViewAction::Send {
                                action: "stopwatch-reset".into(),
                                values: Map::new(),
                            });
                        }
                    });

                    if !sw.laps.is_empty() {
                        let min_split = sw.laps.iter().map(|l| l.split_ms).min();
                        for lap in sw.laps.iter().rev().take(VISIBLE_STOPWATCH_LAPS) {
                            let is_fastest = sw.laps.len() > 1 && Some(lap.split_ms) == min_split;
                            ui.key(lap.index, |ui| {
                                ui.row()
                                    .w_fill()
                                    .px(10)
                                    .py(5)
                                    .bg(if is_fastest {
                                        pal.success_soft
                                    } else {
                                        pal.field
                                    })
                                    .rounded(8)
                                    .items_center()
                                    .children(|ui| {
                                        ui.text(format_args!("#{}", lap.index))
                                            .text_size(12)
                                            .text_color(if is_fastest {
                                                pal.success
                                            } else {
                                                pal.fg_dim
                                            });
                                        ui.spacer();
                                        ui.text(format_args!("+{}", stopwatch_text(lap.split_ms)))
                                            .text_size(11)
                                            .tabular_nums(true)
                                            .text_color(if is_fastest {
                                                pal.success
                                            } else {
                                                pal.fg_faint
                                            });
                                        ui.text(stopwatch_text(lap.total_ms))
                                            .text_size(12)
                                            .tabular_nums(true)
                                            .ml(12)
                                            .text_color(if is_fastest {
                                                pal.success
                                            } else {
                                                pal.fg
                                            });
                                    });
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
    fn duration_validation_rejects_bad_ranges() {
        assert_eq!(parse_duration_fields(["0", "25", "0"]).0, 1_500_000);
        assert!(!parse_duration_fields(["0", "60", "0"]).2.is_empty());
        assert!(!parse_duration_fields(["0", "0", "0"]).2.is_empty());
        assert_eq!(
            format_default_minutes(90),
            ("01".into(), "30".into(), "00".into())
        );
        assert_eq!(
            format_default_minutes(0),
            ("00".into(), "01".into(), "00".into())
        );
    }
}
