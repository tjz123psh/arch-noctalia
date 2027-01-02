use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::glib;
use gtk::prelude::*;
use serde::{Deserialize, Serialize};

use crate::state::AppState;
use crate::ui;
use crate::views::{AppCtx, View};

const HISTORY_POINTS: usize = 24;
const WEEKDAYS: [&str; 7] = [
    "星期日",
    "星期一",
    "星期二",
    "星期三",
    "星期四",
    "星期五",
    "星期六",
];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WorkspaceEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    path: String,
    #[serde(default)]
    desc: Option<String>,
    #[serde(default)]
    icon: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BookmarkEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    icon: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct HubConfig {
    #[serde(default)]
    workspaces: Vec<WorkspaceEntry>,
    #[serde(default)]
    bookmarks: Vec<BookmarkEntry>,
}

fn default_hub_config() -> HubConfig {
    HubConfig {
        workspaces: vec![
            WorkspaceEntry {
                name: "arch-noctalia".into(),
                path: "~/Projects/arch-noctalia".into(),
                desc: Some("系统与侧边栏工程".into()),
                icon: Some("applications-development".into()),
            },
            WorkspaceEntry {
                name: "桌面配置".into(),
                path: "~/.config".into(),
                desc: None,
                icon: Some("emblem-system".into()),
            },
            WorkspaceEntry {
                name: "插件开发".into(),
                path: "~/noctalia-plugins".into(),
                desc: None,
                icon: Some("application-x-addon".into()),
            },
        ],
        bookmarks: vec![
            BookmarkEntry {
                name: "GitHub".into(),
                url: "https://github.com".into(),
                icon: Some("web-browser".into()),
            },
            BookmarkEntry {
                name: "哔哩哔哩".into(),
                url: "https://www.bilibili.com".into(),
                icon: Some("video-display".into()),
            },
        ],
    }
}

fn workspaces_file() -> PathBuf {
    glib::user_config_dir().join("noctalia").join("workspaces.json")
}

fn resolve_home_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        return glib::home_dir().join(rest);
    }
    if raw == "~" {
        return glib::home_dir();
    }
    if raw.is_empty() {
        return glib::home_dir();
    }
    PathBuf::from(raw)
}

pub fn is_safe_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !url.chars().any(|c| c.is_control())
}

fn ensure_workspace_config() {
    let file = workspaces_file();
    if !file.exists() {
        if let Some(parent) = file.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(&default_hub_config()) {
            let _ = fs::write(&file, json);
        }
    }
}

fn load_hub_data() -> HubConfig {
    ensure_workspace_config();
    let Ok(text) = fs::read_to_string(workspaces_file()) else {
        return default_hub_config();
    };
    if let Ok(parsed) = serde_json::from_str::<HubConfig>(&text) {
        let defaults = default_hub_config();
        return HubConfig {
            workspaces: if parsed.workspaces.is_empty() && !text.contains("\"workspaces\"") {
                defaults.workspaces
            } else {
                parsed.workspaces
            },
            bookmarks: if parsed.bookmarks.is_empty() && !text.contains("\"bookmarks\"") {
                defaults.bookmarks
            } else {
                parsed.bookmarks
            },
        };
    }
    if let Ok(list) = serde_json::from_str::<Vec<WorkspaceEntry>>(&text) {
        return HubConfig {
            workspaces: list,
            bookmarks: default_hub_config().bookmarks,
        };
    }
    default_hub_config()
}

fn symbolic_name(value: Option<&str>) -> Option<String> {
    let raw = value?.trim();
    if raw.is_empty()
        || !raw
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return None;
    }
    if raw.ends_with("-symbolic") {
        Some(raw.to_string())
    } else {
        Some(format!("{raw}-symbolic"))
    }
}

fn command_present(bin: &str) -> bool {
    glib::find_program_in_path(bin).is_some()
        || ["/usr/bin/", "/usr/local/bin/", "/bin/"]
            .iter()
            .any(|dir| Path::new(dir).join(bin).exists())
}

#[derive(Clone, Debug)]
struct EditorChoice {
    program: String,
    args: Vec<String>,
    label: String,
    missing: bool,
}

fn editor_choice(configured: &str) -> Option<EditorChoice> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let mut parts = trimmed.split_whitespace();
        let prog = parts.next()?.to_string();
        let args: Vec<String> = parts.map(str::to_string).collect();
        let found = command_present(&prog);
        return Some(EditorChoice {
            label: prog.clone(),
            program: prog,
            args,
            missing: !found,
        });
    }
    for (bin, label) in [("code", "Code"), ("codium", "VSCodium"), ("zed", "Zed")] {
        if command_present(bin) {
            return Some(EditorChoice {
                program: bin.to_string(),
                args: Vec::new(),
                label: label.to_string(),
                missing: false,
            });
        }
    }
    if command_present("kitty") && command_present("nvim") {
        return Some(EditorChoice {
            program: "kitty".to_string(),
            args: vec!["-e".to_string(), "nvim".to_string()],
            label: "nvim".to_string(),
            missing: false,
        });
    }
    None
}

fn spawn_detached(program: &str, args: &[&str]) -> bool {
    Command::new(program)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok()
}

fn spawn_editor(choice: &EditorChoice, target: &Path) -> bool {
    let mut cmd = Command::new(&choice.program);
    cmd.args(&choice.args)
        .arg(target)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    cmd.spawn().is_ok()
}

#[derive(Clone, Debug)]
struct CpuStat {
    total_idle: u64,
    total_all: u64,
    cores: Vec<(u64, u64)>,
}

fn parse_cpu_line(line: &str) -> Option<(u64, u64)> {
    let vals: Vec<u64> = line
        .split_whitespace()
        .skip(1)
        .filter_map(|s| s.parse().ok())
        .collect();
    if vals.len() < 4 {
        return None;
    }
    let idle = vals[3] + vals.get(4).copied().unwrap_or(0);
    let total: u64 = vals.iter().sum();
    Some((idle, total))
}

fn read_proc_stat() -> Option<CpuStat> {
    let text = fs::read_to_string("/proc/stat").ok()?;
    let mut lines = text.lines();
    let (total_idle, total_all) = parse_cpu_line(lines.next()?)?;
    let mut cores = Vec::new();
    for line in lines {
        if let Some(rest) = line.strip_prefix("cpu") {
            if rest.bytes().next().is_some_and(|b| b.is_ascii_digit()) {
                if let Some(pair) = parse_cpu_line(line) {
                    cores.push(pair);
                }
            }
        }
    }
    Some(CpuStat {
        total_idle,
        total_all,
        cores,
    })
}

struct MemInfo {
    total: u64,
    used: u64,
    avail: u64,
    cache: u64,
    percent: f64,
}

fn read_proc_meminfo() -> Option<MemInfo> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let mut total = 0u64;
    let mut avail = 0u64;
    let mut cached = 0u64;
    let mut buffers = 0u64;
    let parse_kb = |line: &str| -> u64 {
        line.split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0)
            * 1024
    };
    for line in text.lines() {
        if line.starts_with("MemTotal:") {
            total = parse_kb(line);
        } else if line.starts_with("MemAvailable:") {
            avail = parse_kb(line);
        } else if line.starts_with("Cached:") {
            cached = parse_kb(line);
        } else if line.starts_with("Buffers:") {
            buffers = parse_kb(line);
        }
    }
    let used = total.saturating_sub(avail);
    let percent = if total > 0 {
        (used as f64 / total as f64) * 100.0
    } else {
        0.0
    };
    Some(MemInfo {
        total,
        used,
        avail,
        cache: cached + buffers,
        percent,
    })
}

fn read_proc_net() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/net/dev").ok()?;
    let mut rx = 0u64;
    let mut tx = 0u64;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("lo:") {
            continue;
        }
        let Some((_iface, rest)) = trimmed.split_once(':') else {
            continue;
        };
        let parts: Vec<u64> = rest
            .split_whitespace()
            .filter_map(|s| s.parse().ok())
            .collect();
        rx += parts.first().copied().unwrap_or(0);
        tx += parts.get(8).copied().unwrap_or(0);
    }
    Some((rx, tx))
}

fn read_proc_disk() -> Option<(u64, u64)> {
    let text = fs::read_to_string("/proc/diskstats").ok()?;
    let mut read_bytes = 0u64;
    let mut write_bytes = 0u64;
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        let dev = parts.get(2).copied().unwrap_or("");
        let is_whole_nvme = dev.starts_with("nvme") && dev.contains('n') && !dev.contains('p');
        let is_whole_sd = dev.len() == 3 && dev.starts_with("sd") && dev.as_bytes()[2].is_ascii_lowercase();
        if is_whole_nvme || is_whole_sd {
            read_bytes += parts.get(5).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 512;
            write_bytes += parts.get(9).and_then(|s| s.parse::<u64>().ok()).unwrap_or(0) * 512;
        }
    }
    Some((read_bytes, write_bytes))
}

pub fn pick_hwmon_temp(entries: &[(String, i64)]) -> Option<i64> {
    for preferred in ["k10temp", "coretemp", "zenpower", "cpu_thermal", "acpitz"] {
        for (name, temp_c) in entries {
            if name == preferred && (20..115).contains(temp_c) {
                return Some(*temp_c);
            }
        }
    }
    entries.iter().find(|(_, t)| (20..115).contains(t)).map(|(_, t)| *t)
}

fn read_hwmon_temp() -> Option<i64> {
    let dir = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut entries = Vec::new();
    for entry in dir.flatten() {
        let path = entry.path();
        let name = fs::read_to_string(path.join("name"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if let Ok(raw) = fs::read_to_string(path.join("temp1_input")) {
            if let Ok(mc) = raw.trim().parse::<i64>() {
                entries.push((name, (mc as f64 / 1000.0).round() as i64));
            }
        }
    }
    pick_hwmon_temp(&entries)
}

fn detect_battery_dir() -> Option<PathBuf> {
    let dir = fs::read_dir("/sys/class/power_supply").ok()?;
    let mut candidates: Vec<PathBuf> = dir
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("BAT"))
        })
        .map(|e| e.path())
        .collect();
    candidates.sort();
    candidates.into_iter().next()
}

fn read_battery(dir: Option<&Path>) -> Option<(i64, bool)> {
    let dir = dir?;
    let cap: i64 = fs::read_to_string(dir.join("capacity"))
        .ok()?
        .trim()
        .parse()
        .ok()?;
    let status = fs::read_to_string(dir.join("status")).unwrap_or_default();
    Some((cap, status.trim() == "Charging"))
}

fn read_proc_uptime() -> String {
    let Ok(text) = fs::read_to_string("/proc/uptime") else {
        return String::new();
    };
    let secs = text
        .split_whitespace()
        .next()
        .and_then(|s| s.parse::<f64>().ok())
        .unwrap_or(0.0) as u64;
    let days = secs / 86400;
    let hours = (secs % 86400) / 3600;
    let mins = (secs % 3600) / 60;
    if days > 0 {
        format!("运行 {days}天{hours}时")
    } else if hours > 0 {
        format!("运行 {hours}小时{mins}分")
    } else {
        format!("运行 {mins}分钟")
    }
}

fn read_top_tasks() -> Vec<(String, f64)> {
    let Ok(output) = Command::new("ps")
        .args(["-eo", "comm,%cpu", "--sort=-%cpu"])
        .output()
    else {
        return Vec::new();
    };
    if !output.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut tasks = Vec::new();
    for line in text.lines().skip(1) {
        let mut parts = line.split_whitespace();
        let (Some(name), Some(cpu_s)) = (parts.next(), parts.next()) else {
            continue;
        };
        if name == "ps" || name == "sh" {
            continue;
        }
        let cpu = cpu_s.parse::<f64>().unwrap_or(0.0);
        tasks.push((name.to_string(), cpu));
        if tasks.len() >= 3 {
            break;
        }
    }
    tasks
}

fn format_bytes(bytes: u64) -> String {
    let gib = bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    format!("{gib:.1} GiB")
}

fn format_speed(bps: u64) -> String {
    if bps < 1024 {
        format!("{bps} B/s")
    } else if bps < 1024 * 1024 {
        format!("{:.1} KB/s", bps as f64 / 1024.0)
    } else {
        format!("{:.1} MB/s", bps as f64 / (1024.0 * 1024.0))
    }
}

struct BarState {
    fraction: Cell<f64>,
    reveal: Cell<f64>,
    area: gtk::DrawingArea,
}

fn make_fraction_bar(height: i32, names: &[&str]) -> Rc<BarState> {
    let area = gtk::DrawingArea::builder()
        .content_height(height)
        .hexpand(true)
        .can_target(false)
        .build();
    area.add_css_class("home-fraction");
    ui::add_classes(&area, names);
    let state = Rc::new(BarState {
        fraction: Cell::new(0.0),
        reveal: Cell::new(1.0),
        area: area.clone(),
    });
    let st = Rc::clone(&state);
    area.set_draw_func(move |w, cr, width, h| {
        let width = width as f64;
        let h = h as f64;
        if width < 2.0 {
            return;
        }
        let radius = h / 2.0;
        let acc = w.color();
        cr.save().ok();
        cr.arc(radius, radius, radius, std::f64::consts::FRAC_PI_2, std::f64::consts::FRAC_PI_2 * 3.0);
        cr.arc((width - radius).max(radius), radius, radius, std::f64::consts::FRAC_PI_2 * 3.0, std::f64::consts::FRAC_PI_2);
        cr.set_source_rgba(acc.red() as f64, acc.green() as f64, acc.blue() as f64, (acc.alpha() * 0.16) as f64);
        let _ = cr.fill();
        cr.restore().ok();
        let filled = st.fraction.get().clamp(0.0, 1.0) * width * st.reveal.get().max(0.0);
        if filled < 2.0 {
            return;
        }
        let r2 = radius.min(filled / 2.0);
        cr.save().ok();
        cr.arc(r2, radius, r2, std::f64::consts::FRAC_PI_2, std::f64::consts::FRAC_PI_2 * 3.0);
        cr.arc((filled - r2).max(r2), radius, r2, std::f64::consts::FRAC_PI_2 * 3.0, std::f64::consts::FRAC_PI_2);
        cr.set_source_rgba(acc.red() as f64, acc.green() as f64, acc.blue() as f64, acc.alpha() as f64);
        let _ = cr.fill();
        cr.restore().ok();
    });
    state
}

struct SparkState {
    values: RefCell<Vec<f64>>,
    reveal: Cell<f64>,
    area: gtk::DrawingArea,
}

fn make_sparkline(height: i32, ceiling: Option<f64>) -> Rc<SparkState> {
    let area = gtk::DrawingArea::builder()
        .content_height(height)
        .hexpand(true)
        .can_target(false)
        .build();
    area.add_css_class("home-sparkline");
    let state = Rc::new(SparkState {
        values: RefCell::new(vec![0.0; HISTORY_POINTS]),
        reveal: Cell::new(1.0),
        area: area.clone(),
    });
    let st = Rc::clone(&state);
    area.set_draw_func(move |w, cr, width, h| {
        let width = width as f64;
        let h = h as f64;
        if width < 4.0 || h < 4.0 {
            return;
        }
        let values = st.values.borrow();
        let max_val = values.iter().copied().fold(0.0f64, f64::max);
        if max_val < 1.0 {
            return;
        }
        cr.save().ok();
        let reveal = st.reveal.get();
        if reveal < 1.0 {
            cr.rectangle(0.0, 0.0, width * reveal.max(0.0), h);
            cr.clip();
        }
        let top = ceiling.unwrap_or_else(|| max_val.max(1.0));
        let step = width / (values.len().saturating_sub(1).max(1) as f64);
        // Leave 3px bottom breathing room so strokes never hug the hairline border.
        let pad_top = 2.0;
        let pad_bottom = 3.0;
        let usable = (h - pad_top - pad_bottom).max(2.0);
        let y = |v: f64| h - pad_bottom - (v / top).clamp(0.0, 1.0) * usable;
        let acc = w.color();
        cr.move_to(0.0, h - pad_bottom);
        cr.line_to(0.0, y(values[0]));
        for (i, v) in values.iter().enumerate() {
            cr.line_to(i as f64 * step, y(*v));
        }
        cr.line_to(width, y(*values.last().unwrap_or(&0.0)));
        cr.line_to(width, h - pad_bottom);
        cr.close_path();
        cr.set_source_rgba(acc.red() as f64, acc.green() as f64, acc.blue() as f64, 0.14);
        let _ = cr.fill();
        cr.move_to(0.0, y(values[0]));
        for (i, v) in values.iter().enumerate() {
            cr.line_to(i as f64 * step, y(*v));
        }
        cr.set_line_width(1.5);
        cr.set_line_join(gtk::cairo::LineJoin::Round);
        cr.set_source_rgba(acc.red() as f64, acc.green() as f64, acc.blue() as f64, 0.85);
        let _ = cr.stroke();
        cr.restore().ok();
    });
    state
}

struct TaskRow {
    name: gtk::Label,
    meter: Rc<BarState>,
    cpu: gtk::Label,
}

pub struct HomeView {
    ctx: Rc<AppCtx>,
    widget: gtk::ScrolledWindow,
    page: gtk::Box,
    date_label: gtk::Label,
    status_text: gtk::Label,
    time_main: gtk::Label,
    time_sec: gtk::Label,
    temp_label: gtk::Label,
    cpu_value: gtk::Label,
    cpu_spark: Rc<SparkState>,
    core_strip: gtk::DrawingArea,
    core_percents: Rc<RefCell<Vec<f64>>>,
    core_reveal: Rc<Cell<f64>>,
    ram_label: gtk::Label,
    ram_value: gtk::Label,
    ram_bar: Rc<BarState>,
    disk_value: gtk::Label,
    disk_spark: Rc<SparkState>,
    net_value: gtk::Label,
    net_spark: Rc<SparkState>,
    task_rows: Rc<Vec<TaskRow>>,
    project_list: gtk::Box,
    battery_dir: Option<PathBuf>,
    last_stat: RefCell<Option<CpuStat>>,
    last_net: RefCell<Option<(u64, u64)>>,
    last_disk: RefCell<Option<(u64, u64)>>,
    last_sample_us: Cell<i64>,
    task_counter: Cell<u32>,
    task_in_flight: Rc<Cell<bool>>,
    shown: Rc<Cell<bool>>,
    reduced_motion: Cell<bool>,
    intro_run: Cell<u64>,
    intro_source: RefCell<Option<glib::SourceId>>,
    clock_source: RefCell<Option<glib::SourceId>>,
    hw_source: RefCell<Option<glib::SourceId>>,
}

impl HomeView {
    pub fn new(ctx: Rc<AppCtx>) -> Rc<Self> {
        let page = ui::vbox(10, &["home-page", "scroll-gutter"]);
        page.set_hexpand(true);
        page.set_vexpand(true);
        let scroller = ui::scrolled(&page);

        let section_row = |text: &str| -> gtk::Box {
            let row = ui::hbox(6, &["mac-section-row"]);
            let lbl = ui::label(text, &["mac-section"]);
            lbl.set_hexpand(true);
            row.append(&lbl);
            row
        };

        // Hero
        let hero = ui::vbox(2, &["mac-group", "home-hero"]);
        let hero_top = ui::hbox(8, &[]);
        let date_label = ui::label("", &["home-date-label"]);
        date_label.set_hexpand(true);
        let status_badge = ui::hbox(5, &["home-live-badge"]);
        let status_icon = ui::icon("battery-good-symbolic", 13);
        status_icon.add_css_class("home-battery-icon");
        let status_text = ui::label("在线", &["caption"]);
        status_badge.append(&status_icon);
        status_badge.append(&status_text);
        hero_top.append(&date_label);
        hero_top.append(&status_badge);
        let time_row = ui::hbox(2, &["home-time-row"]);
        time_row.set_valign(gtk::Align::End);
        let time_main = ui::label("--:--", &["home-time-main"]);
        let time_sec = ui::label(":--", &["home-time-sec"]);
        time_sec.set_valign(gtk::Align::End);
        time_row.append(&time_main);
        time_row.append(&time_sec);
        hero.append(&hero_top);
        hero.append(&time_row);
        page.append(&hero);

        // System
        let sys_section = section_row("系统");
        let temp_label = ui::label("--°C", &["home-temp-label"]);
        sys_section.append(&temp_label);
        page.append(&sys_section);

        let sys_group = ui::vbox(0, &["mac-group"]);
        let mut sys_idx = 0usize;
        let mut hw_row = |name: &str| -> (gtk::Box, gtk::Label, gtk::Label) {
            let b = ui::vbox(5, &["mac-row"]);
            b.add_css_class(&format!("row-in-{}", sys_idx.min(8)));
            sys_idx += 1;
            if sys_group.first_child().is_some() {
                b.add_css_class("mac-sep");
            }
            let head = ui::hbox(8, &[]);
            let lbl = ui::label(name, &["mac-label"]);
            lbl.set_hexpand(true);
            let val = ui::label("", &["mac-value"]);
            head.append(&lbl);
            head.append(&val);
            b.append(&head);
            sys_group.append(&b);
            (b, lbl, val)
        };

        let (cpu_box, _, cpu_value) = hw_row("CPU");
        let cpu_spark = make_sparkline(24, Some(100.0));
        cpu_box.append(&cpu_spark.area);

        let core_count = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(16)
            .clamp(1, 64);
        let core_percents = Rc::new(RefCell::new(vec![0.0f64; core_count]));
        let core_reveal = Rc::new(Cell::new(1.0f64));
        let (core_box, _, _) = hw_row("核心");
        let core_strip = gtk::DrawingArea::builder()
            .content_height(20)
            .hexpand(true)
            .can_target(false)
            .build();
        core_strip.add_css_class("home-core-bars");
        {
            let cp = Rc::clone(&core_percents);
            let crv = Rc::clone(&core_reveal);
            let ctx_draw = Rc::clone(&ctx);
            core_strip.set_draw_func(move |w, cr, width, h| {
                let width = width as f64;
                let h = h as f64;
                let percents = cp.borrow();
                let n = percents.len().max(1);
                if width < n as f64 {
                    return;
                }
                let base = w.color();
                let (ar, ag, ab) = ctx_draw.palette().accent_rgb();
                let cell = width / n as f64;
                let bar_w = (cell * 0.34).clamp(2.0, 4.0);
                cr.set_source_rgba(base.red() as f64, base.green() as f64, base.blue() as f64, 0.10);
                cr.rectangle(0.0, h - 1.0, width, 1.0);
                let _ = cr.fill();
                let reveal = crv.get();
                for (i, raw) in percents.iter().enumerate() {
                    let pct = (*raw / 100.0).clamp(0.0, 1.0);
                    let bar_h = (6.0 + pct * (h - 9.0)) * reveal;
                    let x = cell * i as f64 + (cell - bar_w) / 2.0;
                    if pct > 0.7 {
                        cr.set_source_rgba(ar, ag, ab, 0.9);
                    } else {
                        cr.set_source_rgba(base.red() as f64, base.green() as f64, base.blue() as f64, 0.30 + pct * 0.45);
                    }
                    cr.rectangle(x, h - 1.0 - bar_h, bar_w, bar_h);
                    let _ = cr.fill();
                }
            });
        }
        core_box.append(&core_strip);

        let (ram_box, ram_label, ram_value) = hw_row("内存");
        let ram_bar = make_fraction_bar(6, &["home-progress"]);
        ram_box.append(&ram_bar.area);

        let (disk_box, _, disk_value) = hw_row("NVMe");
        let disk_spark = make_sparkline(18, None);
        disk_box.append(&disk_spark.area);

        let (net_box, _, net_value) = hw_row("网络");
        let net_spark = make_sparkline(18, None);
        net_box.append(&net_spark.area);
        page.append(&sys_group);

        // Processes
        page.append(&section_row("进程"));
        let proc_group = ui::vbox(0, &["mac-group"]);
        let mut task_rows_vec = Vec::with_capacity(3);
        for i in 0..3 {
            let line = ui::hbox(8, &["mac-row", "home-task-row"]);
            line.add_css_class(&format!("row-in-{}", (5 + i).min(8)));
            if proc_group.first_child().is_some() {
                line.add_css_class("mac-sep");
            }
            if i == 0 {
                line.add_css_class("leader");
            }
            let name = ui::label("—", &["mac-label", "home-task-name"]);
            name.set_hexpand(true);
            let meter = make_fraction_bar(5, &["home-task-meter"]);
            meter.area.set_size_request(70, -1);
            meter.area.set_valign(gtk::Align::Center);
            let cpu = ui::label("0.0%", &["mac-value", "home-task-cpu"]);
            cpu.set_xalign(1.0);
            cpu.set_size_request(46, -1);
            line.append(&name);
            line.append(&meter.area);
            line.append(&cpu);
            proc_group.append(&line);
            task_rows_vec.push(TaskRow { name, meter, cpu });
        }
        let task_rows = Rc::new(task_rows_vec);
        page.append(&proc_group);

        // Workspaces & Bookmarks
        let hub_section = section_row("工作台");
        let edit_btn = ui::icon_button("document-edit", "编辑工作区配置 (JSON)", &["launcher-edit-btn"]);
        {
            let ctx_btn = Rc::clone(&ctx);
            edit_btn.connect_clicked(move |_| {
                ensure_workspace_config();
                let cfg = ctx_btn.state().config;
                let file = workspaces_file();
                if let Some(ed) = editor_choice(&cfg.editor_command) {
                    if !ed.missing && spawn_editor(&ed, &file) {
                        ctx_btn.toast(&format!("已在 {} 打开工作区配置", ed.label), false);
                        return;
                    }
                }
                if spawn_detached("xdg-open", &[file.to_string_lossy().as_ref()]) {
                    ctx_btn.toast("已用默认程序打开工作区配置", false);
                } else {
                    ctx_btn.toast("打不开配置文件：没有可用的编辑器", true);
                }
            });
        }
        hub_section.append(&edit_btn);
        page.append(&hub_section);

        let hub_group = ui::vbox(0, &["mac-group"]);
        let project_list = ui::vbox(0, &[]);
        hub_group.append(&project_list);
        page.append(&hub_group);

        Rc::new(Self {
            ctx,
            widget: scroller,
            page,
            date_label,
            status_text,
            time_main,
            time_sec,
            temp_label,
            cpu_value,
            cpu_spark,
            core_strip,
            core_percents,
            core_reveal,
            ram_label,
            ram_value,
            ram_bar,
            disk_value,
            disk_spark,
            net_value,
            net_spark,
            task_rows,
            battery_dir: detect_battery_dir(),
            project_list,
            last_stat: RefCell::new(read_proc_stat()),
            last_net: RefCell::new(read_proc_net()),
            last_disk: RefCell::new(read_proc_disk()),
            last_sample_us: Cell::new(glib::monotonic_time()),
            task_counter: Cell::new(0),
            task_in_flight: Rc::new(Cell::new(false)),
            shown: Rc::new(Cell::new(false)),
            reduced_motion: Cell::new(false),
            intro_run: Cell::new(0),
            intro_source: RefCell::new(None),
            clock_source: RefCell::new(None),
            hw_source: RefCell::new(None),
        })
    }

    fn render_hub(&self) {
        ui::clear_box(&self.project_list);
        let data = load_hub_data();
        let has_kitty = command_present("kitty");
        // Reset row index on every render so entrance stagger never decays.
        let mut row_idx = 0usize;

        for project in data.workspaces {
            let row = ui::hbox(10, &["mac-row", "hub-row"]);
            row.add_css_class(&format!("row-in-{}", (6 + row_idx).min(10)));
            row_idx += 1;
            if self.project_list.first_child().is_some() {
                row.add_css_class("mac-sep");
            }
            let badge = make_hub_badge(
                symbolic_name(project.icon.as_deref()).as_deref().unwrap_or("folder-symbolic"),
                "hub-icon-tool",
            );
            row.append(&badge);
            let meta = ui::vbox(1, &[]);
            meta.set_hexpand(true);
            meta.set_valign(gtk::Align::Center);
            let display_name = if project.name.is_empty() {
                project.path.clone()
            } else {
                project.name.clone()
            };
            let title = ui::label(&display_name, &["mac-label"]);
            meta.append(&title);
            if let Some(desc) = project.desc.as_deref().filter(|s| !s.trim().is_empty()) {
                meta.append(&ui::label(desc, &["hub-sub"]));
            }
            row.append(&meta);

            let resolved = resolve_home_path(&project.path);
            if has_kitty {
                let term = ui::button("终端", None, &["launcher-action-pill", "soft-button"]);
                term.set_valign(gtk::Align::Center);
                term.set_tooltip_text(Some(&format!("在终端打开 {}", resolved.display())));
                let path_clone = resolved;
                let name_clone = display_name;
                let ctx_btn = Rc::clone(&self.ctx);
                term.connect_clicked(move |_| {
                    if spawn_detached("kitty", &["--directory", &path_clone.to_string_lossy()]) {
                        ctx_btn.toast(&format!("已在终端打开 {name_clone}"), false);
                    } else {
                        ctx_btn.toast("无法启动终端", true);
                    }
                });
                row.append(&term);
            }
            self.project_list.append(&row);
        }

        for bookmark in data.bookmarks {
            let row = ui::hbox(10, &["mac-row", "hub-row"]);
            row.add_css_class(&format!("row-in-{}", (6 + row_idx).min(10)));
            row_idx += 1;
            if self.project_list.first_child().is_some() {
                row.add_css_class("mac-sep");
            }
            let link = gtk::Button::new();
            link.add_css_class("hub-link");
            link.set_hexpand(true);
            let inner = ui::hbox(10, &[]);
            inner.set_hexpand(true);
            inner.append(&make_hub_badge(
                symbolic_name(bookmark.icon.as_deref()).as_deref().unwrap_or("web-browser-symbolic"),
                "hub-icon-link",
            ));
            let name = if bookmark.name.is_empty() { "网址" } else { bookmark.name.as_str() };
            let lbl = ui::label(name, &["mac-label"]);
            lbl.set_hexpand(true);
            inner.append(&lbl);
            inner.append(&ui::icon("chevron-right", 14));
            link.set_child(Some(&inner));
            link.set_tooltip_text(Some(&bookmark.url));
            let url = bookmark.url;
            let name_owned = name.to_string();
            let ctx_btn = Rc::clone(&self.ctx);
            link.connect_clicked(move |_| {
                if !is_safe_url(&url) {
                    ctx_btn.toast("已忽略非 http/https 书签地址", true);
                    return;
                }
                if spawn_detached("xdg-open", &[&url]) {
                    ctx_btn.toast(&format!("正在打开 {name_owned}"), false);
                } else {
                    ctx_btn.toast(&format!("无法打开 {name_owned}"), true);
                }
            });
            row.append(&link);
            self.project_list.append(&row);
        }
    }

    fn update_clock(&self) {
        if let Ok(now) = glib::DateTime::now_local() {
            ui::set_label(&self.time_main, &format!("{:02}:{:02}", now.hour(), now.minute()));
            ui::set_label(&self.time_sec, &format!(":{:02}", now.second()));
            let wd = now.day_of_week().rem_euclid(7) as usize;
            ui::set_label(&self.date_label, &format!("{}月{}日 {}", now.month(), now.day_of_month(), WEEKDAYS[wd]));
        }
        let uptime = read_proc_uptime();
        let fallback = if uptime.is_empty() { "在线" } else { uptime.as_str() };
        if let Some((cap, charging)) = read_battery(self.battery_dir.as_deref()) {
            let prefix = if charging { "充电 " } else { "" };
            ui::set_label(&self.status_text, &format!("{prefix}{cap}% · {fallback}"));
        } else {
            ui::set_label(&self.status_text, fallback);
        }
    }

    fn sample_hardware(self: &Rc<Self>) {
        let now = glib::monotonic_time();
        let delta = ((now - self.last_sample_us.get()) as f64 / 1e6).max(0.5);
        self.last_sample_us.set(now);

        let stat = read_proc_stat();
        let mut cpu_pct = 0.0;
        if let (Some(prev), Some(cur)) = (self.last_stat.borrow().as_ref(), stat.as_ref()) {
            let total_d = cur.total_all.saturating_sub(prev.total_all);
            let idle_d = cur.total_idle.saturating_sub(prev.total_idle);
            if total_d > 0 {
                cpu_pct = (((total_d.saturating_sub(idle_d)) as f64 / total_d as f64) * 100.0)
                    .round()
                    .clamp(0.0, 100.0);
            }
            let mut percents = self.core_percents.borrow_mut();
            for (i, slot) in percents.iter_mut().enumerate() {
                if let (Some(p), Some(c)) = (prev.cores.get(i), cur.cores.get(i)) {
                    let ct = c.1.saturating_sub(p.1);
                    let ci = c.0.saturating_sub(p.0);
                    if ct > 0 {
                        *slot = (((ct.saturating_sub(ci)) as f64 / ct as f64) * 100.0)
                            .round()
                            .clamp(0.0, 100.0);
                    }
                }
            }
        }
        *self.last_stat.borrow_mut() = stat;
        {
            let mut h = self.cpu_spark.values.borrow_mut();
            if !h.is_empty() {
                h.remove(0);
            }
            h.push(cpu_pct);
        }
        ui::set_label(&self.cpu_value, &format!("{cpu_pct:.0}%"));
        self.cpu_spark.area.queue_draw();
        self.core_strip.queue_draw();

        if let Some(temp) = read_hwmon_temp() {
            ui::set_label(&self.temp_label, &format!("{temp}°C"));
            ui::set_class(&self.temp_label, "warm", temp > 55 && temp <= 75);
            ui::set_class(&self.temp_label, "hot", temp > 75);
        }

        if let Some(mem) = read_proc_meminfo() {
            if mem.total > 0 {
                ui::set_label(
                    &self.ram_value,
                    &format!("{} / {}", format_bytes(mem.used), format_bytes(mem.total)),
                );
                self.ram_bar.fraction.set((mem.percent / 100.0).clamp(0.01, 1.0));
                self.ram_bar.area.queue_draw();
                self.ram_label.set_tooltip_text(Some(&format!(
                    "可用 {} · 缓存 {}",
                    format_bytes(mem.avail),
                    format_bytes(mem.cache)
                )));
            }
        }

        let disk = read_proc_disk();
        let (read_bps, write_bps) = match (self.last_disk.borrow().as_ref(), disk.as_ref()) {
            (Some(p), Some(c)) => (
                (c.0.saturating_sub(p.0) as f64 / delta).round() as u64,
                (c.1.saturating_sub(p.1) as f64 / delta).round() as u64,
            ),
            _ => (0, 0),
        };
        *self.last_disk.borrow_mut() = disk;
        {
            let mut h = self.disk_spark.values.borrow_mut();
            if !h.is_empty() {
                h.remove(0);
            }
            h.push(read_bps as f64);
        }
        ui::set_label(&self.disk_value, &format!("读 {} · 写 {}", format_speed(read_bps), format_speed(write_bps)));
        self.disk_spark.area.queue_draw();

        let net = read_proc_net();
        let (rx_bps, tx_bps) = match (self.last_net.borrow().as_ref(), net.as_ref()) {
            (Some(p), Some(c)) => (
                (c.0.saturating_sub(p.0) as f64 / delta).round() as u64,
                (c.1.saturating_sub(p.1) as f64 / delta).round() as u64,
            ),
            _ => (0, 0),
        };
        *self.last_net.borrow_mut() = net;
        {
            let mut h = self.net_spark.values.borrow_mut();
            if !h.is_empty() {
                h.remove(0);
            }
            h.push(rx_bps as f64);
        }
        ui::set_label(&self.net_value, &format!("↓ {} ↑ {}", format_speed(rx_bps), format_speed(tx_bps)));
        self.net_spark.area.queue_draw();

        // Spawn `ps` on a background thread so opening the panel never stalls GTK.
        let count = self.task_counter.get().wrapping_add(1);
        self.task_counter.set(count);
        if count % 2 == 1 && !self.task_in_flight.get() {
            self.task_in_flight.set(true);
            let in_flight = Rc::clone(&self.task_in_flight);
            let shown_flag = Rc::clone(&self.shown);
            let rows = Rc::clone(&self.task_rows);
            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(read_top_tasks());
            });
            glib::timeout_add_local(Duration::from_millis(20), move || {
                match rx.try_recv() {
                    Ok(tasks) => {
                        in_flight.set(false);
                        if shown_flag.get() {
                            for (i, row) in rows.iter().enumerate() {
                                if let Some((name, cpu)) = tasks.get(i) {
                                    ui::set_label(&row.name, name);
                                    ui::set_label(&row.cpu, &format!("{cpu:.1}%"));
                                    row.meter.fraction.set((cpu / 100.0).clamp(0.02, 1.0));
                                    row.meter.area.queue_draw();
                                } else {
                                    ui::set_label(&row.name, "—");
                                    ui::set_label(&row.cpu, "0.0%");
                                    row.meter.fraction.set(0.0);
                                    row.meter.area.queue_draw();
                                }
                            }
                        }
                        glib::ControlFlow::Break
                    }
                    Err(std::sync::mpsc::TryRecvError::Empty) => glib::ControlFlow::Continue,
                    Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                        in_flight.set(false);
                        glib::ControlFlow::Break
                    }
                }
            });
        }
    }

    fn play_intro(self: &Rc<Self>) {
        if !self.shown.get() {
            return;
        }
        if let Some(id) = self.intro_source.borrow_mut().take() {
            id.remove();
        }
        if self.reduced_motion.get() {
            self.cpu_spark.reveal.set(1.0);
            self.disk_spark.reveal.set(1.0);
            self.net_spark.reveal.set(1.0);
            self.ram_bar.reveal.set(1.0);
            self.core_reveal.set(1.0);
            for r in self.task_rows.iter() {
                r.meter.reveal.set(1.0);
            }
            self.page.remove_css_class("playing");
            return;
        }
        let run = self.intro_run.get().wrapping_add(1);
        self.intro_run.set(run);
        self.page.remove_css_class("playing");
        let me_cls = Rc::clone(self);
        glib::idle_add_local_once(move || {
            if me_cls.shown.get() && me_cls.intro_run.get() == run {
                me_cls.page.add_css_class("playing");
            }
        });
        let start = glib::monotonic_time();
        self.cpu_spark.reveal.set(0.0);
        self.disk_spark.reveal.set(0.0);
        self.net_spark.reveal.set(0.0);
        self.ram_bar.reveal.set(0.0);
        self.core_reveal.set(0.0);
        for r in self.task_rows.iter() {
            r.meter.reveal.set(0.0);
        }
        let me = Rc::clone(self);
        let id = glib::timeout_add_local(Duration::from_millis(16), move || {
            if !me.shown.get() || me.intro_run.get() != run {
                me.intro_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            let t = ((glib::monotonic_time() - start) as f64 / 720_000.0).clamp(0.0, 1.0);
            let e = 1.0 - (1.0 - t).powi(3);
            me.cpu_spark.reveal.set(e);
            me.disk_spark.reveal.set(e);
            me.net_spark.reveal.set(e);
            me.ram_bar.reveal.set(e);
            me.core_reveal.set(e);
            for r in me.task_rows.iter() {
                r.meter.reveal.set(e);
                r.meter.area.queue_draw();
            }
            me.cpu_spark.area.queue_draw();
            me.disk_spark.area.queue_draw();
            me.net_spark.area.queue_draw();
            me.ram_bar.area.queue_draw();
            me.core_strip.queue_draw();
            if t >= 1.0 {
                me.intro_source.borrow_mut().take();
                return glib::ControlFlow::Break;
            }
            glib::ControlFlow::Continue
        });
        *self.intro_source.borrow_mut() = Some(id);
    }

    fn stop_loops(&self) {
        if let Some(id) = self.intro_source.borrow_mut().take() {
            id.remove();
        }
        self.page.remove_css_class("playing");
        if let Some(id) = self.clock_source.borrow_mut().take() {
            id.remove();
        }
        if let Some(id) = self.hw_source.borrow_mut().take() {
            id.remove();
        }
    }
}

fn make_hub_badge(icon_name: &str, color_class: &str) -> gtk::Box {
    let badge = ui::hbox(0, &["hub-badge"]);
    badge.set_size_request(28, 28);
    badge.set_halign(gtk::Align::Start);
    badge.set_valign(gtk::Align::Center);
    badge.set_hexpand(false);
    let glyph = ui::icon(icon_name, 15);
    glyph.set_hexpand(true);
    glyph.set_halign(gtk::Align::Center);
    glyph.set_valign(gtk::Align::Center);
    glyph.add_css_class(color_class);
    badge.append(&glyph);
    badge
}

impl View for Rc<HomeView> {
    fn widget(&self) -> gtk::Widget {
        self.widget.clone().upcast()
    }

    fn update(&self, state: &AppState) {
        self.reduced_motion.set(state.preferences.reduced_motion || state.config.reduced_motion);
    }

    fn on_show(&self) {
        self.shown.set(true);
        self.render_hub();
        self.update_clock();
        self.sample_hardware();
        self.play_intro();
        if self.clock_source.borrow().is_none() {
            let me = Rc::clone(self);
            let id = glib::timeout_add_local(Duration::from_secs(1), move || {
                if !me.shown.get() {
                    me.clock_source.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                me.update_clock();
                glib::ControlFlow::Continue
            });
            *self.clock_source.borrow_mut() = Some(id);
        }
        if self.hw_source.borrow().is_none() {
            let me = Rc::clone(self);
            let id = glib::timeout_add_local(Duration::from_millis(1600), move || {
                if !me.shown.get() {
                    me.hw_source.borrow_mut().take();
                    return glib::ControlFlow::Break;
                }
                me.sample_hardware();
                glib::ControlFlow::Continue
            });
            *self.hw_source.borrow_mut() = Some(id);
        }
    }

    fn on_hide(&self) {
        self.shown.set(false);
        self.stop_loops();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_scheme_validation_rejects_dangerous_schemes() {
        assert!(is_safe_url("https://github.com"));
        assert!(is_safe_url("http://localhost:8080"));
        assert!(!is_safe_url("file:///etc/passwd"));
        assert!(!is_safe_url("javascript:alert(1)"));
        assert!(!is_safe_url("https://example.com\nrm"));
    }

    #[test]
    fn hwmon_prefers_cpu_sensor_over_acpi() {
        let entries = vec![
            ("acpitz".to_string(), 44),
            ("nvme".to_string(), 40),
            ("k10temp".to_string(), 51),
        ];
        assert_eq!(pick_hwmon_temp(&entries), Some(51));
    }
}
