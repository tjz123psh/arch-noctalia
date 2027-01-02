use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk::pango;
use gtk::prelude::*;
use serde_json::{Map, json};

use crate::state::{AppState, StopwatchModel, TimerModel, now_ms};
use crate::ui;
use crate::views::{AppCtx, View};

const MAX_DURATION_MS: i64 = (99 * 3600 + 59 * 60 + 59) * 1000;
const HISTORY_LIMIT: usize = 8;
const PREVIEW_DELAY_MS: u64 = 160;
const PRESET_SLOTS: usize = 6;
const STOPWATCH_REFRESH_MS: u64 = 50;
const VISIBLE_STOPWATCH_LAPS: usize = 8;
const MAX_STOPWATCH_LAPS: usize = 100;

fn duration_parts(duration_ms: i64) -> [i64; 3] {
    let seconds = (duration_ms as f64 / 1000.0).ceil().max(0.0) as i64;
    [seconds / 3600, (seconds / 60) % 60, seconds % 60]
}

fn clock_text(duration_ms: i64) -> String {
    let parts = duration_parts(duration_ms);
    if parts[0] > 0 {
        format!("{:02}:{:02}:{:02}", parts[0], parts[1], parts[2])
    } else {
        format!("{:02}:{:02}", parts[1], parts[2])
    }
}

fn stopwatch_text(elapsed_ms: i64) -> String {
    let cs = (elapsed_ms.max(0)) / 10;
    let secs = cs / 100;
    let hours = secs / 3600;
    if hours > 0 {
        format!("{hours:02}:{:02}:{:02}.{:02}", (secs / 60) % 60, secs % 60, cs % 100)
    } else {
        format!("{:02}:{:02}.{:02}", (secs / 60) % 60, secs % 60, cs % 100)
    }
}

fn parse_duration_fields(raw: [&str; 3]) -> (i64, [bool; 3], &'static str) {
    let mut invalid = [false; 3];
    let mut parts = [0i64; 3];
    for (i, text) in raw.iter().enumerate() {
        let t = text.trim();
        let valid_digits = t.len() <= 2 && t.bytes().all(|b| b.is_ascii_digit());
        if !valid_digits {
            invalid[i] = true;
            continue;
        }
        let val = if t.is_empty() { 0 } else { t.parse::<i64>().unwrap_or(999) };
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

fn is_operator_token(tok: &str) -> bool {
    matches!(tok, "+" | "−" | "×" | "÷" | "^" | "%")
}

#[derive(Clone)]
struct CalcRequest {
    expression: String,
    commit: bool,
    request_id: String,
    expired: bool,
}

struct HistoryRow {
    button: gtk::Button,
    expr: gtk::Label,
    result: gtk::Label,
    value: RefCell<Option<(String, String)>>,
}

struct PresetSlot {
    duration_ms: Cell<i64>,
    button: gtk::Button,
    label: gtk::Label,
}

struct LapRow {
    row: gtk::Box,
    index: gtk::Label,
    total: gtk::Label,
    split: gtk::Label,
}

#[derive(Clone)]
struct PendingDuration {
    duration_ms: i64,
    timer_identity: String,
}

pub struct ToolsView {
    ctx: Rc<AppCtx>,
    widget: gtk::ScrolledWindow,
    // Calc
    expression: gtk::Entry,
    result_label: gtk::Label,
    calc_message: gtk::Label,
    copy_button: gtk::Button,
    history_expander: gtk::Expander,
    history_heading: gtk::Label,
    empty_history: gtk::Label,
    history_rows: Vec<HistoryRow>,
    copy_value: RefCell<Option<String>>,
    req_seq: Cell<u64>,
    current_req: RefCell<Option<CalcRequest>>,
    preview_source: RefCell<Option<glib::SourceId>>,
    pending_timer: RefCell<Option<glib::SourceId>>,
    preview_queued: Cell<bool>,
    waiting_result: Cell<bool>,
    syncing_expr: Cell<bool>,
    expr_edited: Cell<bool>,
    shown_once: Cell<bool>,
    just_calculated: Cell<bool>,
    is_committed: Cell<bool>,
    history_sig: RefCell<String>,
    // Timer
    timer_card: gtk::Box,
    timer_status: gtk::Label,
    timer_display: gtk::Label,
    timer_progress: gtk::ProgressBar,
    last_fraction: Cell<f64>,
    fields: [gtk::Entry; 3],
    preset_slots: Vec<PresetSlot>,
    start_btn: gtk::Button,
    pause_btn: gtk::Button,
    resume_btn: gtk::Button,
    reset_btn: gtk::Button,
    apply_dur_btn: gtk::Button,
    dur_confirm: gtk::Revealer,
    dur_confirm_text: gtk::Label,
    dur_row: gtk::Box,
    dur_hint: gtk::Label,
    timer_error_label: gtk::Label,
    timer_ready: Cell<bool>,
    timer_loaded: Cell<bool>,
    duration_edited: Cell<bool>,
    setting_duration: Cell<bool>,
    timer_model: RefCell<TimerModel>,
    timer_error: RefCell<String>,
    pending_duration: RefCell<Option<PendingDuration>>,
    // Stopwatch
    sw_status: gtk::Label,
    sw_display: gtk::Label,
    sw_start: gtk::Button,
    sw_pause: gtk::Button,
    sw_resume: gtk::Button,
    sw_lap: gtk::Button,
    sw_reset: gtk::Button,
    sw_error: gtk::Label,
    sw_history: gtk::Expander,
    sw_history_heading: gtk::Label,
    sw_empty_laps: gtk::Label,
    sw_lap_rows: Vec<LapRow>,
    sw_ready: Cell<bool>,
    sw_model: RefCell<StopwatchModel>,
    sw_error_text: RefCell<String>,
    sw_laps_sig: RefCell<String>,
    sw_source: RefCell<Option<glib::SourceId>>,
    visible: Cell<bool>,
}

impl ToolsView {
    pub fn new(ctx: Rc<AppCtx>) -> Rc<Self> {
        let page = ui::vbox(16, &["tools-page", "scroll-gutter"]);
        page.set_valign(gtk::Align::Fill);
        page.set_hexpand(true);
        page.set_vexpand(true);
        let header = ui::hbox(8, &["page-header"]);
        header.append(&ui::label("工具", &["page-title"]));
        page.append(&header);
        let scroller = ui::scrolled(&page);

        // Calculator
        let calc_card = ui::card(&["tools-card", "rise", "rise-0"]);
        calc_card.set_spacing(0);
        let display_pane = ui::vbox(4, &["calc-display-pane"]);
        let calc_header = ui::hbox(6, &[]);
        let calc_title = ui::label("计算器", &["section-title"]);
        calc_title.set_hexpand(true);
        let copy_button = ui::icon_button("copy", "复制计算结果", &[]);
        calc_header.append(&calc_title);
        calc_header.append(&copy_button);
        display_pane.append(&calc_header);

        let expression = gtk::Entry::builder()
            .placeholder_text("输入算式，如 (12 + 3) × 4")
            .hexpand(true)
            .max_length(1024)
            .width_chars(10)
            .tooltip_text("支持 + − × ÷、括号、幂 ^、π、e、Ans、sqrt()、abs()；% 表示 ÷100；Enter 计算")
            .build();
        expression.add_css_class("calc-expression");
        display_pane.append(&expression);

        let result_label = ui::label("0", &["result-display"]);
        result_label.set_xalign(1.0);
        result_label.set_selectable(true);
        result_label.set_ellipsize(pango::EllipsizeMode::Middle);
        display_pane.append(&result_label);

        let calc_message = ui::paragraph("", &["caption"]);
        calc_message.set_visible(false);
        display_pane.append(&calc_message);
        calc_card.append(&display_pane);

        let keypad_pane = ui::hbox(8, &["calc-keypad-pane"]);
        let num_grid = gtk::Grid::builder()
            .column_homogeneous(true)
            .row_homogeneous(true)
            .column_spacing(4)
            .row_spacing(4)
            .hexpand(true)
            .build();
        num_grid.add_css_class("number-keypad");
        let op_col = ui::vbox(3, &["operator-column"]);
        op_col.set_hexpand(false);
        op_col.set_size_request(56, -1);
        op_col.set_homogeneous(true);
        keypad_pane.append(&num_grid);
        keypad_pane.append(&op_col);
        calc_card.append(&keypad_pane);

        let history_expander = gtk::Expander::builder().expanded(false).build();
        let history_heading = ui::label("历史记录", &["caption"]);
        history_expander.set_label_widget(Some(&history_heading));
        history_expander.add_css_class("tools-history");
        history_expander.add_css_class("calc-history-pane");
        let hist_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .propagate_natural_width(false)
            .propagate_natural_height(true)
            .max_content_height(158)
            .build();
        hist_scroll.add_css_class("list-scroll");
        let hist_list = ui::vbox(4, &[]);
        let empty_history = ui::label("暂无计算记录", &["caption"]);
        hist_list.append(&empty_history);
        let mut history_rows = Vec::with_capacity(HISTORY_LIMIT);
        for _ in 0..HISTORY_LIMIT {
            let btn = ui::button("", None, &["history-row"]);
            let body = ui::vbox(1, &[]);
            let expr = ui::label("", &["caption"]);
            expr.set_ellipsize(pango::EllipsizeMode::Middle);
            let res = ui::label("", &[]);
            res.set_xalign(1.0);
            res.set_ellipsize(pango::EllipsizeMode::Middle);
            body.append(&expr);
            body.append(&res);
            btn.set_child(Some(&body));
            btn.set_visible(false);
            hist_list.append(&btn);
            history_rows.push(HistoryRow {
                button: btn,
                expr,
                result: res,
                value: RefCell::new(None),
            });
        }
        hist_scroll.set_child(Some(&hist_list));
        history_expander.set_child(Some(&hist_scroll));
        calc_card.append(&history_expander);
        page.append(&calc_card);

        // Countdown
        let timer_card = ui::vbox(7, &["card", "timer-card", "rise", "rise-1"]);
        let timer_header = ui::hbox(8, &["timer-header"]);
        let timer_title = ui::label("倒计时", &["section-title", "timer-title"]);
        timer_title.set_ellipsize(pango::EllipsizeMode::None);
        timer_title.set_hexpand(true);
        let timer_status = ui::label("加载中", &["caption", "timer-status"]);
        timer_header.append(&timer_title);
        timer_header.append(&timer_status);
        timer_card.append(&timer_header);

        let timer_display = ui::label("25:00", &["timer-display"]);
        timer_display.set_xalign(0.5);
        timer_card.append(&timer_display);

        let timer_progress = gtk::ProgressBar::builder()
            .fraction(1.0)
            .hexpand(true)
            .show_text(false)
            .build();
        timer_progress.add_css_class("timer-progress");
        timer_card.append(&timer_progress);

        let dur_row = ui::hbox(8, &["timer-duration-row"]);
        dur_row.set_homogeneous(true);
        let units = ["时", "分", "秒"];
        let tips = [
            "小时，0 至 99；点击后可直接输入替换",
            "分钟，0 至 59；点击后可直接输入替换",
            "秒，0 至 59；点击后可直接输入替换",
        ];
        let make_field = |i: usize| {
            let group = ui::vbox(2, &[]);
            let f = gtk::Entry::builder()
                .text(if i == 1 { "25" } else { "00" })
                .max_length(2)
                .width_chars(2)
                .max_width_chars(2)
                .xalign(0.5)
                .hexpand(true)
                .input_purpose(gtk::InputPurpose::Digits)
                .tooltip_text(tips[i])
                .build();
            f.add_css_class("duration-field");
            let u = ui::label(units[i], &["caption"]);
            u.set_xalign(0.5);
            u.set_mnemonic_widget(Some(&f));
            group.append(&f);
            group.append(&u);
            dur_row.append(&group);
            f
        };
        let fields = [make_field(0), make_field(1), make_field(2)];
        timer_card.append(&dur_row);

        let presets_box = ui::hbox(5, &["timer-presets"]);
        presets_box.set_homogeneous(true);
        let mut preset_slots = Vec::with_capacity(PRESET_SLOTS);
        for _ in 0..PRESET_SLOTS {
            let btn = ui::button("", None, &["preset-button"]);
            let lbl = ui::label("", &[]);
            btn.set_child(Some(&lbl));
            btn.set_visible(false);
            btn.set_hexpand(true);
            presets_box.append(&btn);
            preset_slots.push(PresetSlot {
                duration_ms: Cell::new(0),
                button: btn,
                label: lbl,
            });
        }
        timer_card.append(&presets_box);

        let timer_actions = ui::hbox(7, &["timer-actions"]);
        let start_btn = ui::button("开始", Some("player-play"), &["primary-button"]);
        let pause_btn = ui::button("暂停", Some("player-pause"), &["primary-button"]);
        let resume_btn = ui::button("继续", Some("player-play"), &["primary-button"]);
        let reset_btn = ui::button("重置", Some("rotate-clockwise"), &["timer-reset", "soft-button"]);
        reset_btn.set_tooltip_text(Some("停止当前倒计时，恢复它原来的设定时长"));
        for b in [&start_btn, &pause_btn, &resume_btn, &reset_btn] {
            b.set_hexpand(true);
            timer_actions.append(b);
        }
        timer_card.append(&timer_actions);

        let apply_dur_btn = ui::button("按新时长开始", Some("player-play"), &["soft-button", "timer-apply-duration"]);
        apply_dur_btn.set_visible(false);
        apply_dur_btn.set_tooltip_text(Some("确认后才会替换当前倒计时；只改输入不会改变正在运行或暂停的计时"));
        timer_card.append(&apply_dur_btn);

        let dur_confirm = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .transition_duration(ui::duration::REVEAL)
            .visible(false)
            .build();
        dur_confirm.add_css_class("timer-apply-confirmation");
        let conf_body = ui::vbox(6, &["inline-notice"]);
        let dur_confirm_text = ui::paragraph("", &["caption"]);
        conf_body.append(&dur_confirm_text);
        let conf_actions = ui::hbox(6, &[]);
        let conf_ok = ui::button("确认开始", Some("player-play"), &["primary-button", "timer-confirm-start"]);
        let conf_cancel = ui::button("取消", None, &["soft-button", "timer-cancel-start"]);
        conf_actions.append(&conf_ok);
        conf_actions.append(&conf_cancel);
        conf_body.append(&conf_actions);
        dur_confirm.set_child(Some(&conf_body));
        timer_card.append(&dur_confirm);

        let dur_hint = ui::paragraph("", &["caption"]);
        dur_hint.set_visible(false);
        timer_card.append(&dur_hint);
        let timer_error_label = ui::paragraph("", &["caption", "status-error"]);
        timer_error_label.set_visible(false);
        timer_card.append(&timer_error_label);
        page.append(&timer_card);

        // Stopwatch
        let sw_card = ui::card(&["stopwatch-card", "rise", "rise-3"]);
        sw_card.set_spacing(6);
        sw_card.set_vexpand(true);
        let sw_header = ui::hbox(8, &[]);
        let sw_title = ui::label("秒表", &["section-title"]);
        sw_title.set_hexpand(true);
        let sw_status = ui::label("加载中", &["caption", "stopwatch-status"]);
        sw_header.append(&sw_title);
        sw_header.append(&sw_status);
        sw_card.append(&sw_header);

        let sw_display = ui::label("00:00.00", &["timer-display", "stopwatch-display"]);
        let attrs = pango::AttrList::new();
        attrs.insert(pango::AttrFloat::new_scale(0.8));
        sw_display.set_attributes(Some(&attrs));
        sw_display.set_xalign(0.5);
        sw_display.set_vexpand(true);
        sw_card.append(&sw_display);

        let sw_actions = ui::hbox(6, &["stopwatch-actions"]);
        sw_actions.set_homogeneous(true);
        let sw_start = ui::button("开始", Some("player-play"), &["primary-button", "stopwatch-start"]);
        let sw_pause = ui::button("暂停", Some("player-pause"), &["primary-button", "stopwatch-pause"]);
        let sw_resume = ui::button("继续", Some("player-play"), &["primary-button", "stopwatch-resume"]);
        let sw_lap = ui::button("计次", None, &["soft-button", "stopwatch-lap"]);
        sw_lap.set_tooltip_text(Some("记录累计与本段用时；最多 100 次，旧记录不会被丢弃"));
        let sw_reset = ui::button("重置", Some("rotate-clockwise"), &["soft-button", "stopwatch-reset"]);
        sw_reset.set_tooltip_text(Some("将秒表归零并清空计次；不影响倒计时"));
        for b in [&sw_start, &sw_pause, &sw_resume, &sw_lap, &sw_reset] {
            b.set_hexpand(true);
            sw_actions.append(b);
        }
        sw_card.append(&sw_actions);

        let sw_error = ui::paragraph("", &["caption", "status-error", "stopwatch-error"]);
        sw_error.set_visible(false);
        sw_card.append(&sw_error);

        let sw_history = gtk::Expander::builder().expanded(false).visible(false).build();
        sw_history.add_css_class("stopwatch-history");
        let sw_history_heading = ui::label("计次", &["caption"]);
        sw_history.set_label_widget(Some(&sw_history_heading));
        let sw_scroll = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vscrollbar_policy(gtk::PolicyType::Automatic)
            .propagate_natural_width(false)
            .propagate_natural_height(true)
            .max_content_height(132)
            .build();
        sw_scroll.add_css_class("list-scroll");
        let sw_list = ui::vbox(5, &[]);
        let sw_empty_laps = ui::label("暂无计次", &["caption"]);
        sw_list.append(&sw_empty_laps);
        let mut sw_lap_rows = Vec::with_capacity(VISIBLE_STOPWATCH_LAPS);
        for _ in 0..VISIBLE_STOPWATCH_LAPS {
            let row = ui::hbox(8, &["stopwatch-lap-row"]);
            let idx = ui::label("", &["caption"]);
            let total = ui::label("", &["caption"]);
            total.set_hexpand(true);
            total.set_xalign(1.0);
            let split = ui::label("", &["caption"]);
            split.set_xalign(1.0);
            row.append(&idx);
            row.append(&total);
            row.append(&split);
            row.set_visible(false);
            sw_list.append(&row);
            sw_lap_rows.push(LapRow { row, index: idx, total, split });
        }
        sw_scroll.set_child(Some(&sw_list));
        sw_history.set_child(Some(&sw_scroll));
        sw_card.append(&sw_history);
        page.append(&sw_card);

        let view = Rc::new(Self {
            ctx,
            widget: scroller,
            expression,
            result_label,
            calc_message,
            copy_button,
            history_expander,
            history_heading,
            empty_history,
            history_rows,
            copy_value: RefCell::new(Some("0".to_string())),
            req_seq: Cell::new(0),
            current_req: RefCell::new(None),
            preview_source: RefCell::new(None),
            pending_timer: RefCell::new(None),
            preview_queued: Cell::new(false),
            waiting_result: Cell::new(false),
            syncing_expr: Cell::new(false),
            expr_edited: Cell::new(false),
            shown_once: Cell::new(false),
            just_calculated: Cell::new(false),
            is_committed: Cell::new(false),
            history_sig: RefCell::new(String::new()),
            timer_card,
            timer_status,
            timer_display,
            timer_progress,
            last_fraction: Cell::new(1.0),
            fields,
            preset_slots,
            start_btn,
            pause_btn,
            resume_btn,
            reset_btn,
            apply_dur_btn,
            dur_confirm,
            dur_confirm_text,
            dur_row,
            dur_hint,
            timer_error_label,
            timer_ready: Cell::new(false),
            timer_loaded: Cell::new(false),
            duration_edited: Cell::new(false),
            setting_duration: Cell::new(false),
            timer_model: RefCell::new(TimerModel::default()),
            timer_error: RefCell::new(String::new()),
            pending_duration: RefCell::new(None),
            sw_status,
            sw_display,
            sw_start,
            sw_pause,
            sw_resume,
            sw_lap,
            sw_reset,
            sw_error,
            sw_history,
            sw_history_heading,
            sw_empty_laps,
            sw_lap_rows,
            sw_ready: Cell::new(false),
            sw_model: RefCell::new(StopwatchModel::default()),
            sw_error_text: RefCell::new(String::new()),
            sw_laps_sig: RefCell::new(String::new()),
            sw_source: RefCell::new(None),
            visible: Cell::new(false),
        });

        // Build keypad buttons now that `view` exists.
        let number_keys: [(&str, Option<&str>, Option<&str>); 18] = [
            ("C", None, Some("清空算式")),
            ("(", Some("("), Some("左括号")),
            (")", Some(")"), Some("右括号")),
            ("7", Some("7"), None),
            ("8", Some("8"), None),
            ("9", Some("9"), None),
            ("4", Some("4"), None),
            ("5", Some("5"), None),
            ("6", Some("6"), None),
            ("1", Some("1"), None),
            ("2", Some("2"), None),
            ("3", Some("3"), None),
            ("0", Some("0"), None),
            (".", Some("."), None),
            ("%", Some("%"), Some("百分比（除以 100）")),
            ("Ans", Some("Ans"), Some("上次确认的计算结果")),
            ("√", Some("sqrt("), Some("平方根")),
            ("^", Some("^"), Some("乘方")),
        ];
        let op_keys: [(&str, Option<&str>, Option<&str>); 6] = [
            ("⌫", None, Some("退格")),
            ("÷", Some("÷"), None),
            ("×", Some("×"), None),
            ("−", Some("−"), None),
            ("+", Some("+"), None),
            ("=", None, Some("计算并记入历史")),
        ];
        let make_key = |label: &str, token: Option<&str>, tip: Option<&str>, is_op: bool, rise: usize| {
            let mut classes = vec!["key-button", if is_op { "operator-key" } else { "number-key" }];
            if label == "=" {
                classes.extend(["equals-button", "primary-button", "primary"]);
            }
            if label == "Ans" {
                classes.push("key-memory");
            }
            let btn = ui::button(label, None, &classes);
            btn.add_css_class("rise");
            btn.add_css_class(&format!("rise-{}", rise.min(8)));
            btn.set_hexpand(!is_op);
            btn.set_focus_on_click(false);
            if let Some(t) = tip {
                btn.set_tooltip_text(Some(t));
            }
            let v = Rc::clone(&view);
            let lbl = label.to_string();
            let tok = token.map(str::to_string);
            btn.connect_clicked(move |_| match lbl.as_str() {
                "=" => v.evaluate(),
                "⌫" => v.erase_char(),
                "C" => {
                    v.just_calculated.set(false);
                    v.is_committed.set(false);
                    ui::set_label(&v.result_label, "0");
                    ui::set_class(&v.result_label, "previewing", false);
                    ui::set_class(&v.result_label, "committed", false);
                    v.expression.set_text("");
                    v.focus_expression();
                }
                _ => {
                    if let Some(t) = &tok {
                        v.insert_token(t);
                    }
                }
            });
            btn
        };
        for (idx, (lbl, tok, tip)) in number_keys.iter().enumerate() {
            let btn = make_key(lbl, *tok, *tip, false, 1 + (idx % 3) + (idx / 3));
            num_grid.attach(&btn, (idx % 3) as i32, (idx / 3) as i32, 1, 1);
        }
        for (idx, (lbl, tok, tip)) in op_keys.iter().enumerate() {
            let btn = make_key(lbl, *tok, *tip, true, 2 + idx);
            op_col.append(&btn);
        }

        // Calc signals
        {
            let v = Rc::clone(&view);
            view.copy_button.connect_clicked(move |_| {
                if let Some(val) = v.copy_value.borrow().clone() {
                    if v.ctx.copy(&val) {
                        v.ctx.toast("结果已复制", false);
                    }
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.expression.connect_changed(move |_| {
                if v.syncing_expr.get() {
                    return;
                }
                v.is_committed.set(false);
                v.expr_edited.set(true);
                v.cancel_preview();
                v.new_request(false);
                v.preview_queued.set(true);
                v.schedule_preview();
            });
        }
        {
            let v = Rc::clone(&view);
            view.expression.connect_activate(move |_| v.evaluate());
        }
        for row in &view.history_rows {
            let v = Rc::clone(&view);
            let val_ref = row.value.clone();
            row.button.connect_clicked(move |_| {
                if let Some((expr, _)) = val_ref.borrow().clone() {
                    v.expression.set_text(&expr);
                    v.expression.set_position(-1);
                    v.focus_expression();
                }
            });
        }

        // Timer signals
        for field in &view.fields {
            let focus = gtk::EventControllerFocus::new();
            let f_clone = field.clone();
            focus.connect_enter(move |_| {
                let f = f_clone.clone();
                glib::idle_add_local_once(move || {
                    if f.has_focus() && f.selection_bounds().is_none() {
                        f.select_region(0, -1);
                    }
                });
            });
            field.add_controller(focus);

            let v = Rc::clone(&view);
            field.connect_changed(move |_| {
                if v.setting_duration.get() {
                    return;
                }
                v.duration_edited.set(true);
                v.update_duration_form();
            });
            let v2 = Rc::clone(&view);
            field.connect_activate(move |_| v2.start_timer());
        }
        for (idx, slot) in view.preset_slots.iter().enumerate() {
            let v = Rc::clone(&view);
            slot.button.connect_clicked(move |_| {
                let ms = v.preset_slots[idx].duration_ms.get();
                if ms > 0 {
                    v.set_duration(ms, true);
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.start_btn.connect_clicked(move |_| v.start_timer());
        }
        {
            let v = Rc::clone(&view);
            view.pause_btn.connect_clicked(move |_| {
                v.cancel_duration_replacement();
                if v.timer_ready.get() && v.timer_model.borrow().status == "running" {
                    v.ctx.send_empty("timer-pause");
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.resume_btn.connect_clicked(move |_| {
                v.cancel_duration_replacement();
                if v.timer_ready.get() && v.timer_model.borrow().status == "paused" {
                    v.ctx.send_empty("timer-resume");
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.reset_btn.connect_clicked(move |_| {
                v.cancel_duration_replacement();
                if v.timer_ready.get() && v.timer_model.borrow().status != "idle" {
                    v.ctx.send_empty("timer-reset");
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.apply_dur_btn.connect_clicked(move |_| {
                let status = v.timer_model.borrow().status.clone();
                if !v.timer_ready.get() || !matches!(status.as_str(), "running" | "paused") {
                    return;
                }
                let (ms, _, err) = v.read_duration();
                if !err.is_empty() || ms == v.timer_model.borrow().duration_ms {
                    return;
                }
                *v.pending_duration.borrow_mut() = Some(PendingDuration {
                    duration_ms: ms,
                    timer_identity: v.timer_identity(),
                });
                ui::set_label(
                    &v.dur_confirm_text,
                    &format!("替换当前倒计时，从 {} 重新开始？", clock_text(ms)),
                );
                v.dur_confirm.set_visible(true);
                v.dur_confirm.set_reveal_child(true);
            });
        }
        {
            view.dur_confirm.connect_child_revealed_notify(move |rev| {
                if !rev.reveals_child() && !rev.is_child_revealed() {
                    rev.set_visible(false);
                }
            });
        }
        {
            let v = Rc::clone(&view);
            conf_ok.connect_clicked(move |_| {
                let req = v.pending_duration.borrow().clone();
                let (ms, _, err) = v.read_duration();
                v.cancel_duration_replacement();
                let Some(req) = req else { return };
                let status = v.timer_model.borrow().status.clone();
                if !v.timer_ready.get()
                    || req.timer_identity != v.timer_identity()
                    || !err.is_empty()
                    || req.duration_ms != ms
                    || !matches!(status.as_str(), "running" | "paused")
                {
                    return;
                }
                v.set_duration(req.duration_ms, true);
                let mut map = Map::new();
                map.insert("durationMs".into(), json!(req.duration_ms));
                v.ctx.send("timer-start", map);
            });
        }
        {
            let v = Rc::clone(&view);
            conf_cancel.connect_clicked(move |_| v.cancel_duration_replacement());
        }

        // Stopwatch signals
        {
            let v = Rc::clone(&view);
            view.sw_start.connect_clicked(move |_| v.start_stopwatch());
        }
        {
            let v = Rc::clone(&view);
            view.sw_resume.connect_clicked(move |_| v.start_stopwatch());
        }
        {
            let v = Rc::clone(&view);
            view.sw_pause.connect_clicked(move |_| {
                if v.sw_ready.get() && v.sw_model.borrow().status == "running" {
                    v.ctx.send_empty("stopwatch-pause");
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.sw_lap.connect_clicked(move |_| {
                let m = v.sw_model.borrow();
                if v.sw_ready.get() && m.status == "running" && m.laps.len() < MAX_STOPWATCH_LAPS {
                    drop(m);
                    v.ctx.send_empty("stopwatch-lap");
                }
            });
        }
        {
            let v = Rc::clone(&view);
            view.sw_reset.connect_clicked(move |_| {
                let m = v.sw_model.borrow();
                if v.sw_ready.get()
                    && (m.status != "idle" || m.elapsed_ms > 0 || !m.laps.is_empty())
                {
                    drop(m);
                    v.ctx.send_empty("stopwatch-reset");
                }
            });
        }

        view.render_timer();
        view.render_stopwatch();
        view
    }

    fn focus_expression(&self) {
        if self.expression.root().is_some() {
            self.expression.grab_focus_without_selecting();
        }
    }

    fn cancel_preview(&self) {
        if let Some(id) = self.preview_source.borrow_mut().take() {
            id.remove();
        }
    }

    fn new_request(self: &Rc<Self>, commit: bool) -> CalcRequest {
        let seq = self.req_seq.get().wrapping_add(1);
        self.req_seq.set(seq);
        let req = CalcRequest {
            expression: self.expression.text().to_string(),
            commit,
            request_id: seq.to_string(),
            expired: false,
        };
        *self.current_req.borrow_mut() = Some(req.clone());
        self.waiting_result.set(true);
        if let Some(old) = self.pending_timer.borrow_mut().take() {
            old.remove();
        }
        *self.copy_value.borrow_mut() = None;
        ui::set_sensitive(&self.copy_button, false);
        if self.expression.text().trim().is_empty() {
            ui::set_label(&self.result_label, "0");
            ui::set_class(&self.result_label, "previewing", false);
            ui::set_class(&self.result_label, "committed", false);
        } else {
            ui::set_class(&self.result_label, "previewing", !self.is_committed.get());
            ui::set_class(&self.result_label, "committed", self.is_committed.get());
        }
        ui::set_visible(&self.calc_message, false);
        let v = Rc::clone(self);
        let timer = glib::timeout_add_local_once(Duration::from_secs(8), move || {
            v.pending_timer.borrow_mut().take();
            if !v.waiting_result.get() {
                return;
            }
            v.waiting_result.set(false);
            if let Some(cur) = v.current_req.borrow_mut().as_mut() {
                cur.expired = true;
            }
            ui::set_label(&v.result_label, "—");
            ui::set_sensitive(&v.copy_button, false);
            ui::set_label(&v.calc_message, "计算服务无响应，请重试");
            ui::set_visible(&v.calc_message, true);
            ui::set_class(&v.calc_message, "status-error", true);
        });
        *self.pending_timer.borrow_mut() = Some(timer);
        req
    }

    fn send_request(&self, req: &CalcRequest) {
        if self
            .current_req
            .borrow()
            .as_ref()
            .is_some_and(|c| c.request_id == req.request_id)
        {
            self.preview_queued.set(false);
            let mut map = Map::new();
            map.insert("expression".into(), json!(req.expression));
            map.insert("commit".into(), json!(req.commit));
            map.insert("requestId".into(), json!(req.request_id));
            self.ctx.send("calc-evaluate", map);
        }
    }

    fn schedule_preview(self: &Rc<Self>) {
        self.cancel_preview();
        if !self.preview_queued.get() {
            return;
        }
        let Some(req) = self.current_req.borrow().clone() else {
            return;
        };
        let v = Rc::clone(self);
        let id = glib::timeout_add_local_once(Duration::from_millis(PREVIEW_DELAY_MS), move || {
            v.preview_source.borrow_mut().take();
            v.send_request(&req);
        });
        *self.preview_source.borrow_mut() = Some(id);
    }

    fn evaluate(self: &Rc<Self>) {
        let cur_text = self.expression.text().to_string();
        if self.waiting_result.get()
            && self
                .current_req
                .borrow()
                .as_ref()
                .is_some_and(|r| r.commit && r.expression == cur_text)
        {
            return;
        }
        self.cancel_preview();
        self.preview_queued.set(false);
        self.just_calculated.set(true);
        self.is_committed.set(true);
        let req = self.new_request(true);
        self.send_request(&req);
    }

    fn insert_token(&self, mut token: &str) {
        let is_op = is_operator_token(token);
        let sel = self.expression.selection_bounds();
        if self.just_calculated.get() && sel.is_none() {
            self.just_calculated.set(false);
            let copy = self.copy_value.borrow().clone();
            if is_op {
                if let Some(val) = copy.filter(|s| s != "—") {
                    self.expression.set_text(&val);
                    self.expression.set_position(val.chars().count() as i32);
                }
            } else if token != "(" {
                self.expression.set_text("");
            }
        }
        if is_op && self.expression.selection_bounds().is_none() {
            let pos = self.expression.position();
            if pos > 0 {
                let text = self.expression.text();
                if let Some(prev_ch) = text.chars().nth((pos - 1) as usize) {
                    let mut buf = [0u8; 4];
                    if is_operator_token(prev_ch.encode_utf8(&mut buf)) {
                        self.expression.delete_text(pos - 1, pos);
                        self.expression.set_position(pos - 1);
                    }
                }
            }
        }
        if token == "(" && self.expression.selection_bounds().is_none() {
            let pos = self.expression.position();
            if pos > 0 {
                let text = self.expression.text();
                if let Some(prev_ch) = text.chars().nth((pos - 1) as usize) {
                    if prev_ch.is_ascii_digit() || matches!(prev_ch, 'π' | 'e' | ')') {
                        token = "×(";
                    }
                }
            }
        }
        let mut pos = if let Some((s, e)) = self.expression.selection_bounds() {
            self.expression.delete_text(s, e);
            s
        } else {
            self.expression.position()
        };
        self.expression.insert_text(token, &mut pos);
        self.expression.set_position(pos);
        self.focus_expression();
    }

    fn erase_char(&self) {
        self.just_calculated.set(false);
        if let Some((s, e)) = self.expression.selection_bounds() {
            self.expression.delete_text(s, e);
            self.expression.set_position(s);
        } else {
            let pos = self.expression.position();
            if pos > 0 {
                self.expression.delete_text(pos - 1, pos);
                self.expression.set_position(pos - 1);
            }
        }
        self.focus_expression();
    }

    fn timer_identity(&self) -> String {
        let m = self.timer_model.borrow();
        format!("{}:{}:{}", m.status, m.duration_ms, m.deadline_ms.unwrap_or(-1))
    }

    fn cancel_duration_replacement(&self) {
        *self.pending_duration.borrow_mut() = None;
        self.dur_confirm.set_reveal_child(false);
        if !self.dur_confirm.is_child_revealed() {
            self.dur_confirm.set_visible(false);
        }
    }

    fn read_duration(&self) -> (i64, [bool; 3], &'static str) {
        let a = self.fields[0].text();
        let b = self.fields[1].text();
        let c = self.fields[2].text();
        parse_duration_fields([a.as_str(), b.as_str(), c.as_str()])
    }

    fn update_duration_form(&self) {
        let (ms, invalid, err) = self.read_duration();
        for (i, field) in self.fields.iter().enumerate() {
            ui::set_class(field, "error", invalid[i]);
        }
        for slot in &self.preset_slots {
            ui::set_class(
                &slot.button,
                "selected",
                err.is_empty() && slot.duration_ms.get() == ms,
            );
        }
        let m = self.timer_model.borrow();
        let active = matches!(m.status.as_str(), "running" | "paused");
        let changed = active && err.is_empty() && ms != m.duration_ms;
        drop(m);
        if let Some(pd) = self.pending_duration.borrow().clone() {
            if !self.timer_ready.get()
                || !changed
                || pd.duration_ms != ms
                || pd.timer_identity != self.timer_identity()
            {
                self.cancel_duration_replacement();
            }
        }
        ui::set_visible(&self.apply_dur_btn, changed);
        ui::set_sensitive(&self.apply_dur_btn, self.timer_ready.get() && changed);
        let tip = if active {
            "当前计时保持不变；点击“按新时长开始”才会应用输入并重新计时"
        } else {
            "预设只填入时长；点击开始后计时"
        };
        self.dur_row.set_tooltip_text(Some(tip));
        ui::set_label(&self.dur_hint, err);
        ui::set_visible(&self.dur_hint, !err.is_empty());
        ui::set_class(&self.dur_hint, "status-error", !err.is_empty());
        ui::set_sensitive(&self.start_btn, self.timer_ready.get() && err.is_empty() && !active);
    }

    fn set_duration(&self, duration_ms: i64, edited: bool) {
        self.setting_duration.set(true);
        for (i, val) in duration_parts(duration_ms).into_iter().enumerate() {
            let text = format!("{val:02}");
            if self.fields[i].text().as_str() != text {
                self.fields[i].set_text(&text);
            }
        }
        self.setting_duration.set(false);
        if edited {
            self.duration_edited.set(true);
        }
        self.update_duration_form();
    }

    fn start_timer(&self) {
        if !self.timer_ready.get()
            || matches!(self.timer_model.borrow().status.as_str(), "running" | "paused")
        {
            return;
        }
        let (ms, _, err) = self.read_duration();
        if !err.is_empty() {
            self.ctx.toast(err, true);
            return;
        }
        self.set_duration(ms, true);
        let mut map = Map::new();
        map.insert("durationMs".into(), json!(ms));
        self.ctx.send("timer-start", map);
    }

    fn apply_presets(&self, list: &[i32]) {
        let mut minutes: Vec<i32> = list
            .iter()
            .copied()
            .filter(|m| (1..=5999).contains(m))
            .take(PRESET_SLOTS)
            .collect();
        if minutes.is_empty() {
            minutes = vec![5, 15, 25, 60];
        }
        for (i, slot) in self.preset_slots.iter().enumerate() {
            let valid = i < minutes.len();
            slot.duration_ms
                .set(if valid { minutes[i] as i64 * 60_000 } else { 0 });
            ui::set_visible(&slot.button, valid);
            if valid {
                let text = format!("{} 分", minutes[i]);
                ui::set_label(&slot.label, &text);
                slot.button
                    .set_tooltip_text(Some(&format!("填入 {text}，不会启动或改变当前倒计时")));
            }
        }
        self.update_duration_form();
    }

    fn render_timer(&self) {
        let m = self.timer_model.borrow();
        let remaining = if m.status == "finished" {
            0
        } else if m.status == "running" {
            m.deadline_ms
                .map(|d| (d - now_ms()).clamp(0, m.duration_ms))
                .unwrap_or(m.remaining_ms.clamp(0, m.duration_ms))
        } else {
            m.remaining_ms.clamp(0, m.duration_ms)
        };
        ui::set_label(&self.timer_display, &clock_text(remaining));
        let num = (remaining as f64 / 1000.0).ceil();
        let den = (m.duration_ms as f64 / 1000.0).ceil().max(1.0);
        let frac = (num / den).min(1.0);
        if (frac - self.last_fraction.get()).abs() > f64::EPSILON {
            self.timer_progress.set_fraction(frac);
            self.last_fraction.set(frac);
        }
        let status_text = if !self.timer_ready.get() {
            "加载中"
        } else {
            match m.status.as_str() {
                "running" => "计时中",
                "paused" => "已暂停",
                "finished" => "已完成",
                _ => "未开始",
            }
        };
        let status = m.status.clone();
        drop(m);
        ui::set_label(&self.timer_status, status_text);
        ui::set_class(&self.timer_card, "timer-running", self.timer_ready.get() && status == "running");
        ui::set_class(&self.timer_card, "timer-finished", self.timer_ready.get() && status == "finished");
        ui::set_visible(&self.start_btn, !matches!(status.as_str(), "running" | "paused"));
        ui::set_visible(&self.pause_btn, status == "running");
        ui::set_visible(&self.resume_btn, status == "paused");
        ui::set_sensitive(&self.pause_btn, self.timer_ready.get() && status == "running");
        ui::set_sensitive(&self.resume_btn, self.timer_ready.get() && status == "paused");
        ui::set_sensitive(&self.reset_btn, self.timer_ready.get() && status != "idle");
        let err = self.timer_error.borrow();
        ui::set_label(&self.timer_error_label, err.as_str());
        ui::set_visible(&self.timer_error_label, !err.is_empty());
        self.update_duration_form();
    }

    fn start_stopwatch(&self) {
        if self.sw_ready.get() && self.sw_model.borrow().status != "running" {
            self.ctx.send_empty("stopwatch-start");
        }
    }

    fn update_sw_clock(&self) {
        let m = self.sw_model.borrow();
        let elapsed = if m.status == "running" {
            m.elapsed_ms + (now_ms() - m.started_at_ms.unwrap_or(now_ms())).max(0)
        } else {
            m.elapsed_ms
        };
        ui::set_label(&self.sw_display, &stopwatch_text(elapsed));
    }

    fn cancel_sw_refresh(&self) {
        if let Some(id) = self.sw_source.borrow_mut().take() {
            id.remove();
        }
    }

    fn sync_sw_refresh(self: &Rc<Self>) {
        if !self.visible.get()
            || !self.sw_ready.get()
            || self.sw_model.borrow().status != "running"
        {
            self.cancel_sw_refresh();
            return;
        }
        if self.sw_source.borrow().is_some() {
            return;
        }
        let v = Rc::clone(self);
        let id = glib::timeout_add_local(Duration::from_millis(STOPWATCH_REFRESH_MS), move || {
            if !v.visible.get()
                || !v.sw_ready.get()
                || v.sw_model.borrow().status != "running"
            {
                v.sw_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            v.update_sw_clock();
            glib::ControlFlow::Continue
        });
        *self.sw_source.borrow_mut() = Some(id);
    }

    fn render_stopwatch(&self) {
        self.update_sw_clock();
        let m = self.sw_model.borrow().clone();
        let status_lbl = if !self.sw_ready.get() {
            "加载中"
        } else {
            match m.status.as_str() {
                "running" => "计时中",
                "paused" => "已暂停",
                _ => "未开始",
            }
        };
        ui::set_label(&self.sw_status, status_lbl);
        ui::set_visible(&self.sw_start, m.status == "idle");
        ui::set_visible(&self.sw_pause, m.status == "running");
        ui::set_visible(&self.sw_resume, m.status == "paused");
        ui::set_sensitive(&self.sw_start, self.sw_ready.get() && m.status == "idle");
        ui::set_sensitive(&self.sw_pause, self.sw_ready.get() && m.status == "running");
        ui::set_sensitive(&self.sw_resume, self.sw_ready.get() && m.status == "paused");
        ui::set_sensitive(
            &self.sw_lap,
            self.sw_ready.get() && m.status == "running" && m.laps.len() < MAX_STOPWATCH_LAPS,
        );
        ui::set_sensitive(
            &self.sw_reset,
            self.sw_ready.get() && (m.status != "idle" || m.elapsed_ms > 0 || !m.laps.is_empty()),
        );
        let err = self.sw_error_text.borrow();
        ui::set_label(&self.sw_error, err.as_str());
        ui::set_visible(&self.sw_error, !err.is_empty());

        let sig = format!("{}:{:?}", m.laps.len(), m.laps.iter().rev().take(VISIBLE_STOPWATCH_LAPS).collect::<Vec<_>>());
        if sig == *self.sw_laps_sig.borrow() {
            return;
        }
        *self.sw_laps_sig.borrow_mut() = sig;
        let heading = if m.laps.is_empty() {
            "计次".to_string()
        } else if m.laps.len() > VISIBLE_STOPWATCH_LAPS {
            format!("计次 · {}（显示最近 8 次）", m.laps.len())
        } else {
            format!("计次 · {}", m.laps.len())
        };
        ui::set_label(&self.sw_history_heading, &heading);
        ui::set_visible(&self.sw_empty_laps, m.laps.is_empty());
        ui::set_visible(&self.sw_history, !m.laps.is_empty());
        if m.laps.is_empty() && self.sw_history.is_expanded() {
            self.sw_history.set_expanded(false);
        }
        let (min_split, max_split) = if m.laps.len() >= 2 {
            let mut mn = i64::MAX;
            let mut mx = i64::MIN;
            for l in &m.laps {
                mn = mn.min(l.split_ms);
                mx = mx.max(l.split_ms);
            }
            (mn, mx)
        } else {
            (i64::MAX, i64::MIN)
        };
        let recent: Vec<_> = m.laps.iter().rev().take(VISIBLE_STOPWATCH_LAPS).collect();
        for (i, row) in self.sw_lap_rows.iter().enumerate() {
            let Some(lap) = recent.get(i) else {
                ui::set_visible(&row.row, false);
                continue;
            };
            ui::set_visible(&row.row, true);
            ui::set_label(&row.index, &format!("#{:02}", lap.index));
            ui::set_label(&row.total, &stopwatch_text(lap.total_ms));
            ui::set_label(&row.split, &format!("+{}", stopwatch_text(lap.split_ms)));
            let highlight = m.laps.len() >= 2 && min_split != max_split;
            ui::set_class(&row.row, "lap-fastest", highlight && lap.split_ms == min_split);
            ui::set_class(&row.row, "lap-slowest", highlight && lap.split_ms == max_split);
        }
    }
}

impl View for Rc<ToolsView> {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn update(&self, state: &AppState) {
        let reduced = state.preferences.reduced_motion || state.config.reduced_motion;
        self.dur_confirm.set_transition_duration(ui::motion_ms(reduced, "reveal"));
        self.apply_presets(&state.config.timer_presets);

        // Calculator
        let calc = &state.calc;
        let accept = match self.current_req.borrow().as_ref() {
            Some(cur) => cur.request_id == calc.request_id && cur.expression == calc.expression,
            None => true,
        };
        if accept {
            if !self.expr_edited.get() && self.current_req.borrow().is_none() {
                self.syncing_expr.set(true);
                if self.expression.text().as_str() != calc.expression {
                    self.expression.set_text(&calc.expression);
                    self.expression.set_position(-1);
                }
                self.syncing_expr.set(false);
                if let Ok(seq) = calc.request_id.parse::<u64>() {
                    if seq > self.req_seq.get() {
                        self.req_seq.set(seq);
                    }
                }
            }
            let was_expired = self.current_req.borrow().as_ref().is_some_and(|r| r.expired);
            if let Some(id) = self.pending_timer.borrow_mut().take() {
                id.remove();
            }
            if was_expired {
                *self.current_req.borrow_mut() = None;
            } else {
                self.waiting_result.set(false);
                let has_err = !calc.error.is_empty();
                let copy_val = if has_err { None } else { Some(calc.result.clone()) };
                *self.copy_value.borrow_mut() = copy_val.clone();
                if self.is_committed.get() {
                    ui::set_label(&self.result_label, if has_err { "—" } else { &calc.result });
                    ui::set_label(&self.calc_message, &calc.error);
                    ui::set_visible(&self.calc_message, has_err);
                    ui::set_class(&self.calc_message, "status-error", has_err);
                    ui::set_class(&self.result_label, "committed", !has_err);
                    ui::set_class(&self.result_label, "previewing", false);
                } else {
                    ui::set_visible(&self.calc_message, false);
                    if let Some(v) = &copy_val {
                        ui::set_label(&self.result_label, v);
                    }
                    ui::set_class(&self.result_label, "committed", false);
                    ui::set_class(&self.result_label, "previewing", true);
                }
                self.result_label.set_tooltip_text(copy_val.as_deref());
                ui::set_sensitive(&self.copy_button, copy_val.is_some());

                let records: Vec<(String, String)> = calc
                    .history
                    .iter()
                    .take(HISTORY_LIMIT)
                    .map(|h| (h.expression.clone(), h.result.clone()))
                    .collect();
                let sig = format!("{records:?}");
                if sig != *self.history_sig.borrow() {
                    *self.history_sig.borrow_mut() = sig;
                    let heading = if records.is_empty() {
                        "历史记录".to_string()
                    } else {
                        format!("历史记录 · {}", records.len())
                    };
                    ui::set_label(&self.history_heading, &heading);
                    ui::set_visible(&self.empty_history, records.is_empty());
                    for (i, row) in self.history_rows.iter().enumerate() {
                        if let Some((e, r)) = records.get(i) {
                            *row.value.borrow_mut() = Some((e.clone(), r.clone()));
                            ui::set_visible(&row.button, true);
                            ui::set_label(&row.expr, e);
                            ui::set_label(&row.result, &format!("= {r}"));
                            row.button.set_tooltip_text(Some(&format!("{e} = {r} · 点击复用算式")));
                        } else {
                            *row.value.borrow_mut() = None;
                            ui::set_visible(&row.button, false);
                        }
                    }
                }
            }
        }

        // Timer
        let t = &state.timer.timer;
        let valid_t = matches!(t.status.as_str(), "idle" | "running" | "paused" | "finished")
            && (1000..=MAX_DURATION_MS).contains(&t.duration_ms);
        self.timer_ready.set(state.timer.ready && valid_t);
        *self.timer_error.borrow_mut() = if !state.timer.error.is_empty() {
            state.timer.error.clone()
        } else if state.timer.ready && !valid_t {
            "倒计时状态暂不可用".to_string()
        } else {
            String::new()
        };
        if valid_t {
            *self.timer_model.borrow_mut() = t.clone();
        }
        if self.timer_ready.get() && !self.timer_loaded.get() {
            self.timer_loaded.set(true);
            if !self.duration_edited.get() {
                self.set_duration(t.duration_ms, false);
            }
        }
        self.render_timer();

        // Stopwatch
        let sw = &state.stopwatch.stopwatch;
        let valid_sw = sw.version == 1
            && matches!(sw.status.as_str(), "idle" | "running" | "paused")
            && sw.elapsed_ms >= 0
            && (sw.status != "running" || sw.started_at_ms.is_some());
        self.sw_ready.set(state.stopwatch.ready && valid_sw);
        *self.sw_error_text.borrow_mut() = if !state.stopwatch.error.is_empty() {
            state.stopwatch.error.clone()
        } else if state.stopwatch.ready && !valid_sw {
            "秒表状态暂不可用".to_string()
        } else {
            String::new()
        };
        if valid_sw {
            *self.sw_model.borrow_mut() = sw.clone();
        }
        self.render_stopwatch();
        self.sync_sw_refresh();
    }

    fn on_show(&self) {
        self.visible.set(true);
        self.render_stopwatch();
        self.sync_sw_refresh();
        if !self.shown_once.get() && self.expression.root().is_some() {
            self.focus_expression();
            self.shown_once.set(true);
        }
        self.render_timer();
        if self.preview_queued.get() {
            self.schedule_preview();
        }
    }

    fn on_hide(&self) {
        self.visible.set(false);
        if let Some(id) = self.pending_timer.borrow_mut().take() {
            id.remove();
            self.waiting_result.set(false);
        }
        self.cancel_sw_refresh();
        self.cancel_preview();
        self.cancel_duration_replacement();
    }

    fn handle_escape(&self) -> bool {
        if self.pending_duration.borrow().is_some() {
            self.cancel_duration_replacement();
            return true;
        }
        if self.sw_history.is_visible() && self.sw_history.is_expanded() {
            self.sw_history.set_expanded(false);
            return true;
        }
        if self.history_expander.is_expanded() {
            self.history_expander.set_expanded(false);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duration_validation_checks_bounds_and_format() {
        assert_eq!(parse_duration_fields(["00", "25", "00"]).0, 1_500_000);
        assert_eq!(parse_duration_fields(["00", "00", "00"]).2, "倒计时至少 1 秒，最长 99:59:59");
        assert!(parse_duration_fields(["00", "60", "00"]).1[1]);
        assert!(parse_duration_fields(["100", "00", "00"]).1[0]);
        assert_eq!(clock_text(65_000), "01:05");
        assert_eq!(stopwatch_text(3_661_050), "01:01:01.05");
    }
}
