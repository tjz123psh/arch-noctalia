use std::collections::VecDeque;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpui::{Color, Gradient, IconName, Rect, Sizing, Ui};
use serde::{Deserialize, Serialize};

use crate::palette::{Palette, home_dir, user_config_dir};
use crate::state::{AppState, now_ms};
use crate::views::{ViewAction, action_chip, icon_button, mac_group, mac_row, rise_dir, section_header};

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
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct BookmarkEntry {
    #[serde(default)]
    name: String,
    #[serde(default)]
    url: String,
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
                desc: Some("系统与侧边栏核心工程".into()),
            },
            WorkspaceEntry {
                name: "桌面配置".into(),
                path: "~/.config".into(),
                desc: Some("~/.config 桌面配置目录".into()),
            },
            WorkspaceEntry {
                name: "插件开发".into(),
                path: "~/noctalia-plugins".into(),
                desc: Some("Noctalia 插件源码".into()),
            },
        ],
        bookmarks: vec![
            BookmarkEntry {
                name: "GitHub".into(),
                url: "https://github.com".into(),
            },
            BookmarkEntry {
                name: "哔哩哔哩".into(),
                url: "https://www.bilibili.com".into(),
            },
        ],
    }
}

fn workspaces_file() -> PathBuf {
    user_config_dir().join("noctalia").join("workspaces.json")
}

fn resolve_home_path(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    if raw == "~" || raw.is_empty() {
        return home_dir();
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

fn command_present(bin: &str) -> bool {
    if bin.contains('/') {
        return Path::new(bin).exists();
    }
    if let Some(path) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path) {
            if dir.join(bin).exists() {
                return true;
            }
        }
    }
    ["/usr/bin/", "/usr/local/bin/", "/bin/"]
        .iter()
        .any(|dir| Path::new(dir).join(bin).exists())
}

fn open_config_in_editor(configured: &str, target: &Path) -> Option<Child> {
    let trimmed = configured.trim();
    if !trimmed.is_empty() {
        let mut parts = trimmed.split_whitespace();
        if let Some(prog) = parts.next()
            && command_present(prog)
        {
            return Command::new(prog)
                .args(parts)
                .arg(target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
        }
    }
    for bin in ["code", "codium", "zed"] {
        if command_present(bin) {
            return Command::new(bin)
                .arg(target)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
        }
    }
    if command_present("kitty") && command_present("nvim") {
        return Command::new("kitty")
            .args(["-e", "nvim"])
            .arg(target)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
    }
    None
}

fn spawn_terminal_at(dir: &Path) -> Option<Child> {
    for (bin, flag) in [
        ("kitty", Some("--directory")),
        ("alacritty", Some("--working-directory")),
        ("foot", Some("--working-directory")),
    ] {
        if command_present(bin) {
            let mut cmd = Command::new(bin);
            if let Some(f) = flag {
                cmd.arg(f).arg(dir);
            }
            return cmd
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .ok();
        }
    }
    None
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
        if let Some(rest) = line.strip_prefix("cpu")
            && rest.bytes().next().is_some_and(|b| b.is_ascii_digit())
            && let Some(pair) = parse_cpu_line(line)
        {
            cores.push(pair);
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
    percent: f64,
}

fn read_proc_meminfo() -> Option<MemInfo> {
    let text = fs::read_to_string("/proc/meminfo").ok()?;
    let mut total = 0u64;
    let mut avail = 0u64;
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
        let is_whole_sd =
            dev.len() == 3 && dev.starts_with("sd") && dev.as_bytes()[2].is_ascii_lowercase();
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
    entries
        .iter()
        .find(|(_, t)| (20..115).contains(t))
        .map(|(_, t)| *t)
}

fn read_hwmon_temp() -> Option<i64> {
    let dir = fs::read_dir("/sys/class/hwmon").ok()?;
    let mut entries = Vec::new();
    for entry in dir.flatten() {
        let path = entry.path();
        let name = fs::read_to_string(path.join("name"))
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if let Ok(raw) = fs::read_to_string(path.join("temp1_input"))
            && let Ok(mc) = raw.trim().parse::<i64>()
        {
            entries.push((name, (mc as f64 / 1000.0).round() as i64));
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

fn format_rate(bps: f64) -> String {
    if bps >= 1024.0 * 1024.0 {
        format!("{:.1} MB/s", bps / (1024.0 * 1024.0))
    } else if bps >= 1024.0 {
        format!("{:.1} KB/s", bps / 1024.0)
    } else {
        format!("{:.0} B/s", bps.max(0.0))
    }
}

fn local_clock() -> (String, String, String) {
    let mut t: libc::time_t = 0;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::time(&mut t);
        libc::localtime_r(&t, &mut tm);
    }
    let hm = format!("{:02}:{:02}", tm.tm_hour, tm.tm_min);
    let sec = format!(":{:02}", tm.tm_sec);
    let wd = WEEKDAYS
        .get(tm.tm_wday.clamp(0, 6) as usize)
        .copied()
        .unwrap_or("");
    let date = format!("{}月{}日  {wd}", tm.tm_mon + 1, tm.tm_mday);
    (hm, sec, date)
}

fn sparkline_canvas(
    ui: &mut Ui<'_>,
    history: Vec<f32>,
    height: i32,
    line_color: Color,
    fill_color: Color,
    baseline_color: Color,
    intro: f32,
) {
    ui.canvas(Sizing::FILL, height).paint(move |p| {
        let (w, h) = p.size();
        if w <= 2.0 || h <= 2.0 || history.is_empty() {
            return;
        }
        p.line((0.0, h - 1.0), (w, h - 1.0), 1.0, baseline_color);
        let max_v = history.iter().copied().fold(0.15f32, f32::max);
        let n = history.len();
        let step = if n > 1 { w / (n - 1) as f32 } else { w };
        let top_pad = 3.0;
        let usable_h = (h - top_pad - 2.0).max(2.0);
        for i in 0..n.saturating_sub(1) {
            let x0 = i as f32 * step;
            let x1 = (i + 1) as f32 * step;
            let v0 = (history[i] / max_v).clamp(0.0, 1.0) * intro;
            let v1 = (history[i + 1] / max_v).clamp(0.0, 1.0) * intro;
            let y0 = h - 2.0 - v0 * usable_h;
            let y1 = h - 2.0 - v1 * usable_h;
            if v0 > 0.01 || v1 > 0.01 {
                let bh = ((v0 + v1) * 0.5) * usable_h;
                p.rect(Rect::new(x0, h - 2.0 - bh, (x1 - x0).max(1.0), bh), fill_color);
            }
            p.line((x0, y0), (x1, y1), 1.5, line_color);
        }
    });
}

struct HomeSampleBaseline {
    cpu: Option<CpuStat>,
    net: Option<(u64, u64)>,
    disk: Option<(u64, u64)>,
    at: Instant,
}

struct HomeSampleResult {
    baseline: Option<HomeSampleBaseline>,
    cpu: Option<CpuStat>,
    mem: Option<MemInfo>,
    net: Option<(u64, u64)>,
    disk: Option<(u64, u64)>,
    temp_c: Option<i64>,
    battery: Option<(i64, bool)>,
    uptime: String,
    top_tasks: Vec<(String, f64)>,
    sampled_at: Instant,
}

pub struct HomeView {
    hub: HubConfig,
    prev_cpu: Option<CpuStat>,
    prev_net: Option<(u64, u64)>,
    prev_disk: Option<(u64, u64)>,
    last_sample_at: Option<Instant>,
    battery_dir: Option<PathBuf>,
    cpu_pct: f32,
    core_pcts: Vec<f32>,
    cpu_history: VecDeque<f32>,
    net_history: VecDeque<f32>,
    mem_used: u64,
    mem_total: u64,
    mem_pct: f32,
    net_rx_bps: f64,
    net_tx_bps: f64,
    disk_r_bps: f64,
    disk_w_bps: f64,
    temp_c: Option<i64>,
    battery: Option<(i64, bool)>,
    uptime: String,
    top_tasks: Vec<(String, f64)>,
    clock_hm: String,
    clock_sec: String,
    clock_date: String,
    last_clock_tick: Instant,
    entered_at: Instant,
    sample_inflight: Arc<AtomicBool>,
    sample_out: Arc<Mutex<Option<HomeSampleResult>>>,
    children: Vec<Child>,
}

impl HomeView {
    pub fn new() -> Self {
        let mut cpu_hist = VecDeque::with_capacity(HISTORY_POINTS);
        let mut net_hist = VecDeque::with_capacity(HISTORY_POINTS);
        for _ in 0..HISTORY_POINTS {
            cpu_hist.push_back(0.0);
            net_hist.push_back(0.0);
        }
        let (hm, sec, date) = local_clock();
        Self {
            hub: load_hub_data(),
            prev_cpu: None,
            prev_net: None,
            prev_disk: None,
            last_sample_at: None,
            battery_dir: detect_battery_dir(),
            cpu_pct: 0.0,
            core_pcts: Vec::new(),
            cpu_history: cpu_hist,
            net_history: net_hist,
            mem_used: 0,
            mem_total: 0,
            mem_pct: 0.0,
            net_rx_bps: 0.0,
            net_tx_bps: 0.0,
            disk_r_bps: 0.0,
            disk_w_bps: 0.0,
            temp_c: None,
            battery: None,
            uptime: String::new(),
            top_tasks: Vec::new(),
            clock_hm: hm,
            clock_sec: sec,
            clock_date: date,
            last_clock_tick: Instant::now(),
            entered_at: Instant::now(),
            sample_inflight: Arc::new(AtomicBool::new(false)),
            sample_out: Arc::new(Mutex::new(None)),
            children: Vec::new(),
        }
    }

    pub fn reap_children(&mut self) {
        self.children
            .retain_mut(|child| !matches!(child.try_wait(), Ok(Some(_)) | Err(_)));
    }

    fn track_child(&mut self, child: Child) {
        self.reap_children();
        self.children.push(child);
    }

    pub fn on_show(&mut self, waker: &Arc<dyn Fn() + Send + Sync>) {
        self.reap_children();
        self.hub = load_hub_data();
        self.entered_at = Instant::now();
        self.spawn_sample(waker);
    }

    pub fn reset_anim(&mut self) {
        self.entered_at = Instant::now();
    }

    pub fn spawn_sample(&mut self, waker: &Arc<dyn Fn() + Send + Sync>) {
        if self
            .sample_inflight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        let want_delta = self.prev_cpu.is_none();
        let inflight = Arc::clone(&self.sample_inflight);
        let out = Arc::clone(&self.sample_out);
        let bat_dir = self.battery_dir.clone();
        let wake = Arc::clone(waker);
        thread::spawn(move || {
            let baseline = if want_delta {
                let b = HomeSampleBaseline {
                    cpu: read_proc_stat(),
                    net: read_proc_net(),
                    disk: read_proc_disk(),
                    at: Instant::now(),
                };
                thread::sleep(Duration::from_millis(150));
                Some(b)
            } else {
                None
            };
            let res = HomeSampleResult {
                baseline,
                cpu: read_proc_stat(),
                mem: read_proc_meminfo(),
                net: read_proc_net(),
                disk: read_proc_disk(),
                temp_c: read_hwmon_temp(),
                battery: read_battery(bat_dir.as_deref()),
                uptime: read_proc_uptime(),
                top_tasks: read_top_tasks(),
                sampled_at: Instant::now(),
            };
            if let Ok(mut slot) = out.lock() {
                *slot = Some(res);
            }
            inflight.store(false, Ordering::Release);
            wake();
        });
    }

    pub fn drain_sample(&mut self) -> bool {
        let Some(res) = self.sample_out.lock().ok().and_then(|mut s| s.take()) else {
            return false;
        };
        self.apply_sample(res);
        true
    }

    fn apply_sample(&mut self, res: HomeSampleResult) {
        if let Some(base) = res.baseline {
            if base.cpu.is_some() {
                self.prev_cpu = base.cpu;
            }
            if base.net.is_some() {
                self.prev_net = base.net;
            }
            if base.disk.is_some() {
                self.prev_disk = base.disk;
            }
            self.last_sample_at = Some(base.at);
        }
        let (hm, sec, date) = local_clock();
        self.clock_hm = hm;
        self.clock_sec = sec;
        self.clock_date = date;
        self.last_clock_tick = Instant::now();

        let now = res.sampled_at;
        let dt = self
            .last_sample_at
            .map(|p| now.duration_since(p).as_secs_f64().max(0.1))
            .unwrap_or(1.0);
        self.last_sample_at = Some(now);

        if let Some(cur) = res.cpu {
            if let Some(prev) = &self.prev_cpu {
                let total_d = cur.total_all.saturating_sub(prev.total_all);
                let idle_d = cur.total_idle.saturating_sub(prev.total_idle);
                if total_d > 0 {
                    let pct = ((total_d.saturating_sub(idle_d)) as f64 / total_d as f64 * 100.0)
                        .clamp(0.0, 100.0) as f32;
                    self.cpu_pct = pct;
                    if self.cpu_history.len() >= HISTORY_POINTS {
                        self.cpu_history.pop_front();
                    }
                    self.cpu_history.push_back(pct / 100.0);
                }
                self.core_pcts = cur
                    .cores
                    .iter()
                    .zip(prev.cores.iter())
                    .map(|(c, p)| {
                        let td = c.1.saturating_sub(p.1);
                        let id = c.0.saturating_sub(p.0);
                        if td > 0 {
                            ((td.saturating_sub(id)) as f32 / td as f32).clamp(0.0, 1.0)
                        } else {
                            0.0
                        }
                    })
                    .collect();
            }
            self.prev_cpu = Some(cur);
        }

        if let Some(mem) = res.mem {
            self.mem_total = mem.total;
            self.mem_used = mem.used;
            self.mem_pct = mem.percent as f32;
        }

        if let Some((rx, tx)) = res.net {
            if let Some((prx, ptx)) = self.prev_net {
                self.net_rx_bps = rx.saturating_sub(prx) as f64 / dt;
                self.net_tx_bps = tx.saturating_sub(ptx) as f64 / dt;
                if self.net_history.len() >= HISTORY_POINTS {
                    self.net_history.pop_front();
                }
                self.net_history
                    .push_back(((self.net_rx_bps + self.net_tx_bps) / 1024.0) as f32);
            }
            self.prev_net = Some((rx, tx));
        }

        if let Some((r, w)) = res.disk {
            if let Some((pr, pw)) = self.prev_disk {
                self.disk_r_bps = r.saturating_sub(pr) as f64 / dt;
                self.disk_w_bps = w.saturating_sub(pw) as f64 / dt;
            }
            self.prev_disk = Some((r, w));
        }

        self.temp_c = res.temp_c;
        self.battery = res.battery;
        self.uptime = res.uptime;
        self.top_tasks = res.top_tasks;
    }

    pub fn tick_clock(&mut self) -> bool {
        if self.last_clock_tick.elapsed() >= Duration::from_secs(1) {
            self.last_clock_tick = Instant::now();
            let (hm, sec, date) = local_clock();
            let changed = sec != self.clock_sec || hm != self.clock_hm;
            self.clock_hm = hm;
            self.clock_sec = sec;
            self.clock_date = date;
            return changed;
        }
        false
    }

    pub fn sample_now(&mut self) {
        let res = HomeSampleResult {
            baseline: None,
            cpu: read_proc_stat(),
            mem: read_proc_meminfo(),
            net: read_proc_net(),
            disk: read_proc_disk(),
            temp_c: read_hwmon_temp(),
            battery: read_battery(self.battery_dir.as_deref()),
            uptime: read_proc_uptime(),
            top_tasks: read_top_tasks(),
            sampled_at: Instant::now(),
        };
        self.apply_sample(res);
    }

    pub fn next_wake(&self, _refresh_secs: i32) -> Duration {
        Duration::from_secs(1)
    }

    pub fn sample_interval(&self, refresh_secs: i32) -> Duration {
        Duration::from_secs(refresh_secs.clamp(1, 30) as u64)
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
        let ms = self.entered_at.elapsed().as_secs_f32() * 1000.0;
        let mut animating = false;

        // 1. Hero clock card (with subtle radial accent glow + :SS accent seconds)
        let (hy, ho, ha) = rise_dir(ms, 0, slide_dir, reduced_motion);
        animating |= ha;
        ui.column()
            .w_fill()
            .px(16)
            .py(13)
            .gap(4)
            .bg(pal.group)
            .bg_gradient(Gradient::radial(pal.accent_ghost, Color::hex(0).alpha(0.0)))
            .rounded(14)
            .border(1, pal.border_strong)
            .border_t(1, pal.highlight)
            .offset(0.0, hy)
            .opacity(ho)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8).children(|ui| {
                    ui.text(&self.clock_date)
                        .text_size(11)
                        .text_color(pal.fg_dim);
                    ui.spacer();
                    if let Some((cap, charging)) = self.battery {
                        let status = if charging { "充电" } else { "" };
                        let chip_txt = if self.uptime.is_empty() {
                            format!("{status}{cap}%")
                        } else {
                            format!("{status}{cap}% · {}", self.uptime)
                        };
                        ui.row()
                            .px(8)
                            .py(3)
                            .gap(4)
                            .items_center()
                            .bg(pal.field)
                            .rounded(999)
                            .border(1, pal.border)
                            .children(|ui| {
                                ui.icon(IconName::Battery)
                                    .size(12)
                                    .text_color(if cap <= 20 && !charging {
                                        pal.danger
                                    } else {
                                        pal.success
                                    });
                                ui.text(chip_txt)
                                    .text_size(10)
                                    .tabular_nums(true)
                                    .text_color(pal.fg_dim);
                            });
                    }
                });

                ui.row().items_baseline().gap(3).children(|ui| {
                    ui.text(&self.clock_hm)
                        .text_size(38)
                        .font_bold()
                        .tabular_nums(true)
                        .text_color(pal.fg);
                    ui.text(&self.clock_sec)
                        .text_size(16)
                        .font_bold()
                        .tabular_nums(true)
                        .text_color(pal.accent);
                });

                let timer_active = matches!(state.timer.timer.status.as_str(), "running" | "paused");
                let sw_active = state.stopwatch.stopwatch.status == "running";
                let hs_on = state.system.hotspot.on == Some(true);
                if timer_active || sw_active || hs_on {
                    ui.row().w_fill().pt(4).gap(6).flex_wrap().children(|ui| {
                        if timer_active {
                            let rem = if state.timer.timer.status == "running" {
                                state
                                    .timer
                                    .timer
                                    .deadline_ms
                                    .map(|d| (d - now_ms()).max(0))
                                    .unwrap_or(state.timer.timer.remaining_ms)
                            } else {
                                state.timer.timer.remaining_ms
                            };
                            let secs = (rem + 999) / 1000;
                            if action_chip(
                                ui,
                                &format!("倒计时 {:02}:{:02}", secs / 60, secs % 60),
                                pal.accent_soft,
                                pal.row_active,
                                pal.accent_line,
                                pal.accent,
                                999,
                                24,
                                false,
                            ) {
                                actions.push(ViewAction::SwitchPage("tools".into()));
                            }
                        }
                        if sw_active
                            && action_chip(
                                ui,
                                "秒表计时中",
                                pal.accent_soft,
                                pal.row_active,
                                pal.accent_line,
                                pal.accent,
                                999,
                                24,
                                false,
                            )
                        {
                            actions.push(ViewAction::SwitchPage("tools".into()));
                        }
                        if hs_on
                            && action_chip(
                                ui,
                                "热点已开启",
                                pal.success_soft,
                                pal.row_active,
                                pal.success.alpha(0.4),
                                pal.success,
                                999,
                                24,
                                false,
                            )
                        {
                            actions.push(ViewAction::SwitchPage("hotspot".into()));
                        }
                    });
                }
            });

        // 2. 系统 macOS grouped card (CPU sparkline, per-core bars, RAM bar, NVMe, Net sparkline)
        let (sy, so, sa) = rise_dir(ms, 1, slide_dir, reduced_motion);
        animating |= sa;
        let chart_intro = if reduced_motion {
            1.0
        } else {
            ((ms - 90.0) / 480.0).clamp(0.0, 1.0)
        };
        let chart_eased = 1.0 - (1.0 - chart_intro).powi(3);
        ui.column()
            .w_fill()
            .gap(6)
            .offset(0.0, sy)
            .opacity(so)
            .children(|ui| {
                section_header(pal, ui, "系统", |ui| {
                    if let Some(t) = self.temp_c {
                        ui.text(format_args!("{t}°C"))
                            .text_size(11)
                            .tabular_nums(true)
                            .text_color(if t >= 82 { pal.danger } else { pal.fg_dim });
                    }
                });
                mac_group(pal, ui, |ui| {
                    // CPU row + sparkline
                    ui.column().w_fill().px(14).py(9).gap(6).children(|ui| {
                        ui.row().w_fill().items_center().children(|ui| {
                            ui.text("CPU").text_size(13).text_color(pal.fg);
                            ui.spacer();
                            ui.text(format_args!("{:.0}%", self.cpu_pct))
                                .text_size(12)
                                .tabular_nums(true)
                                .text_color(if self.cpu_pct >= 80.0 {
                                    pal.danger
                                } else {
                                    pal.fg_dim
                                });
                        });
                        let cpu_hist: Vec<f32> = self.cpu_history.iter().copied().collect();
                        sparkline_canvas(
                            ui,
                            cpu_hist,
                            26,
                            if self.cpu_pct >= 80.0 { pal.danger } else { pal.data.alpha(0.85) },
                            pal.accent.alpha(0.10),
                            pal.separator,
                            chart_eased,
                        );
                    });

                    // Per-core mini bar chart
                    if !self.core_pcts.is_empty() {
                        ui.column()
                            .w_fill()
                            .px(14)
                            .py(8)
                            .gap(6)
                            .border_t(1, pal.separator)
                            .children(|ui| {
                                ui.text("核心").text_size(13).text_color(pal.fg);
                                let cores = self.core_pcts.clone();
                                let track = pal.data.alpha(0.28);
                                let bar_col = pal.accent;
                                ui.canvas(Sizing::FILL, 18).paint(move |p| {
                                    let (w, h) = p.size();
                                    let n = cores.len().max(1);
                                    let slot_w = w / n as f32;
                                    let bw = (slot_w * 0.42).clamp(3.0, 7.0);
                                    for (i, v) in cores.iter().enumerate() {
                                        let x = i as f32 * slot_w + (slot_w - bw) * 0.5;
                                        p.rounded(Rect::new(x, 0.0, bw, h), 2.0, track);
                                        let fh = (v * h * chart_eased).max(2.0);
                                        p.rounded(Rect::new(x, h - fh, bw, fh), 2.0, bar_col.alpha(0.45 + 0.55 * v));
                                    }
                                });
                            });
                    }

                    // RAM row + progress bar
                    ui.column()
                        .w_fill()
                        .px(14)
                        .py(9)
                        .gap(6)
                        .border_t(1, pal.separator)
                        .children(|ui| {
                            ui.row().w_fill().items_center().children(|ui| {
                                ui.text("内存").text_size(13).text_color(pal.fg);
                                ui.spacer();
                                ui.text(format_args!(
                                    "{} / {}",
                                    format_bytes(self.mem_used),
                                    format_bytes(self.mem_total)
                                ))
                                .text_size(12)
                                .tabular_nums(true)
                                .text_color(pal.fg_dim);
                            });
                            let pct = (self.mem_pct / 100.0).clamp(0.0, 1.0) * chart_eased;
                            let track = pal.field;
                            let fill = if self.mem_pct >= 85.0 { pal.danger } else { pal.data.alpha(0.6) };
                            ui.canvas(Sizing::FILL, 5).paint(move |p| {
                                let (w, h) = p.size();
                                p.rounded(Rect::new(0.0, 0.0, w, h), 2.5, track);
                                if pct > 0.0 {
                                    p.rounded(Rect::new(0.0, 0.0, w * pct, h), 2.5, fill);
                                }
                            });
                        });

                    // NVMe row
                    mac_row(pal, ui, true, 9, |ui| {
                        ui.text("NVMe").text_size(13).text_color(pal.fg);
                        ui.spacer();
                        ui.text(format_args!(
                            "读 {} · 写 {}",
                            format_rate(self.disk_r_bps),
                            format_rate(self.disk_w_bps)
                        ))
                        .text_size(12)
                        .tabular_nums(true)
                        .text_color(pal.fg_dim);
                    });

                    // Network row + sparkline
                    ui.column()
                        .w_fill()
                        .px(14)
                        .py(9)
                        .gap(6)
                        .border_t(1, pal.separator)
                        .children(|ui| {
                            ui.row().w_fill().items_center().children(|ui| {
                                ui.text("网络").text_size(13).text_color(pal.fg);
                                ui.spacer();
                                ui.text(format_args!(
                                    "↓ {} ↑ {}",
                                    format_rate(self.net_rx_bps),
                                    format_rate(self.net_tx_bps)
                                ))
                                .text_size(12)
                                .tabular_nums(true)
                                .text_color(pal.fg_dim);
                            });
                            let net_hist: Vec<f32> = self.net_history.iter().copied().collect();
                            sparkline_canvas(
                                ui,
                                net_hist,
                                22,
                                pal.data.alpha(0.85),
                                pal.data.alpha(0.14),
                                pal.separator,
                                chart_eased,
                            );
                        });
                });
            });

        // 3. 进程 macOS grouped card with horizontal CPU bars
        if !self.top_tasks.is_empty() {
            let (py, po, pa) = rise_dir(ms, 2, slide_dir, reduced_motion);
            animating |= pa;
            let max_cpu = self
                .top_tasks
                .iter()
                .map(|(_, c)| *c)
                .fold(10.0f64, f64::max) as f32;
            ui.column()
                .w_fill()
                .gap(6)
                .offset(0.0, py)
                .opacity(po)
                .children(|ui| {
                    section_header(pal, ui, "进程", |_| {});
                    mac_group(pal, ui, |ui| {
                        for (i, (name, cpu)) in self.top_tasks.iter().enumerate() {
                            let ratio = ((*cpu as f32) / max_cpu).clamp(0.02, 1.0) * chart_eased;
                            let track = pal.field;
                            let bar = if i == 0 { pal.accent } else { pal.data.alpha(0.65) };
                            mac_row(pal, ui, i > 0, 8, |ui| {
                                ui.column().w(140).children(|ui| {
                                    ui.text(name)
                                        .text_size(12)
                                        .text_color(pal.fg)
                                        .truncate();
                                });
                                ui.canvas(Sizing::FILL, 5).paint(move |p| {
                                    let (w, h) = p.size();
                                    p.rounded(Rect::new(0.0, 0.0, w, h), 2.5, track);
                                    p.rounded(Rect::new(0.0, 0.0, w * ratio, h), 2.5, bar);
                                });
                                ui.column().w(44).items_end().children(|ui| {
                                    ui.text(format_args!("{cpu:.1}%"))
                                        .text_size(11)
                                        .tabular_nums(true)
                                        .text_color(pal.fg_dim);
                                });
                            });
                        }
                    });
                });
        }

        // 4. 工作台 unified macOS group: Workspaces (ONLY 终端 button) + Bookmarks
        let (wy, wo, wa) = rise_dir(ms, 3, slide_dir, reduced_motion);
        animating |= wa;
        let workspaces = self.hub.workspaces.clone();
        let bookmarks = self.hub.bookmarks.clone();
        ui.column()
            .w_fill()
            .gap(6)
            .offset(0.0, wy)
            .opacity(wo)
            .children(|ui| {
                section_header(pal, ui, "工作台", |ui| {
                    if icon_button(ui, IconName::Edit, "编辑工作区配置", true) {
                        let file = workspaces_file();
                        if let Some(child) =
                            open_config_in_editor(&state.config.editor_command, &file)
                        {
                            self.track_child(child);
                        } else {
                            actions.push(ViewAction::Toast {
                                message: "未找到可用编辑器".into(),
                                is_error: true,
                            });
                        }
                    }
                });
                mac_group(pal, ui, |ui| {
                    for (idx, project) in workspaces.iter().enumerate() {
                        ui.key(("ws", idx), |ui| {
                            mac_row(pal, ui, idx > 0, 9, |ui| {
                                // Rounded icon badge
                                ui.row()
                                    .size(28, 28)
                                    .center()
                                    .bg(pal.field)
                                    .rounded(8)
                                    .border(1, pal.border)
                                    .children(|ui| {
                                        let icon = match idx % 3 {
                                            0 => IconName::FileText,
                                            1 => IconName::Cpu,
                                            _ => IconName::Layers,
                                        };
                                        ui.icon(icon).size(15).text_color(pal.mod_tools);
                                    });
                                ui.column().w_fill().gap(1).children(|ui| {
                                    ui.text(&project.name)
                                        .text_size(13)
                                        .font_bold()
                                        .text_color(pal.fg)
                                        .truncate();
                                    let sub = project
                                        .desc
                                        .as_deref()
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or(&project.path);
                                    ui.text(sub)
                                        .text_size(11)
                                        .text_color(pal.fg_dim)
                                        .truncate();
                                });
                                if action_chip(
                                    ui,
                                    "终端",
                                    pal.field,
                                    pal.field_hover,
                                    pal.border,
                                    pal.fg,
                                    8,
                                    28,
                                    false,
                                ) {
                                    let dir = resolve_home_path(&project.path);
                                    if let Some(child) = spawn_terminal_at(&dir) {
                                        self.track_child(child);
                                    } else {
                                        actions.push(ViewAction::Toast {
                                            message: "未能启动终端".into(),
                                            is_error: true,
                                        });
                                    }
                                }
                            });
                        });
                    }
                    for (idx, bm) in bookmarks.iter().enumerate() {
                        let sep = idx > 0 || !workspaces.is_empty();
                        ui.key(("bm", idx), |ui| {
                            let hover = pal.row_hover;
                            let (_, resp) = ui
                                .row()
                                .w_fill()
                                .px(14)
                                .py(9)
                                .gap(10)
                                .items_center()
                                .when(sep, |r| r.border_t(1, pal.separator))
                                .hover(move |s| s.bg(hover))
                                .children_with_response(|ui| {
                                    ui.row()
                                        .size(28, 28)
                                        .center()
                                        .bg(pal.field)
                                        .rounded(8)
                                        .border(1, pal.border)
                                        .children(|ui| {
                                            ui.icon(IconName::Globe)
                                                .size(15)
                                                .text_color(pal.mod_windows);
                                        });
                                    ui.text(&bm.name)
                                        .text_size(13)
                                        .text_color(pal.fg)
                                        .truncate();
                                    ui.spacer();
                                    ui.icon(IconName::ChevronRight)
                                        .size(14)
                                        .text_color(pal.fg_faint);
                                });
                            if resp.clicked() {
                                if is_safe_url(&bm.url) {
                                    if let Ok(child) = Command::new("xdg-open")
                                        .arg(bm.url.trim())
                                        .stdin(Stdio::null())
                                        .stdout(Stdio::null())
                                        .stderr(Stdio::null())
                                        .spawn()
                                    {
                                        self.track_child(child);
                                    }
                                } else {
                                    actions.push(ViewAction::Toast {
                                        message: "不支持的书签地址".into(),
                                        is_error: true,
                                    });
                                }
                            }
                        });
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
    fn safe_url_rejects_non_http_and_controls() {
        assert!(is_safe_url("https://github.com"));
        assert!(is_safe_url("http://127.0.0.1:8080/test"));
        assert!(!is_safe_url("javascript:alert(1)"));
        assert!(!is_safe_url("file:///etc/passwd"));
        assert!(!is_safe_url("https://example.com/\nfoo"));
    }

    #[test]
    fn hwmon_prefers_cpu_sensors() {
        let entries = vec![
            ("nvme".to_string(), 42),
            ("k10temp".to_string(), 61),
            ("acpitz".to_string(), 55),
        ];
        assert_eq!(pick_hwmon_temp(&entries), Some(61));
    }
}
