use serde::{Deserialize, Deserializer};

pub fn default_vec<'de, D, T>(deserializer: D) -> Result<Vec<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    // Noctalia encodes empty Lua tables as `{}`; accept either `[]` or `{}`.
    let value = serde_json::Value::deserialize(deserializer)?;
    match value {
        serde_json::Value::Array(items) => items
            .into_iter()
            .map(serde_json::from_value)
            .collect::<Result<Vec<T>, _>>()
            .map_err(serde::de::Error::custom),
        serde_json::Value::Object(map) if map.is_empty() => Ok(Vec::new()),
        serde_json::Value::Null => Ok(Vec::new()),
        _ => Err(serde::de::Error::custom("expected array or empty object")),
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NoteItem {
    pub id: String,
    pub title: String,
    pub body: String,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotesModel {
    pub version: i64,
    pub revision: i64,
    pub next_id: i64,
    pub active_id: String,
    #[serde(deserialize_with = "default_vec")]
    pub notes: Vec<NoteItem>,
    #[serde(deserialize_with = "default_vec")]
    pub trash: Vec<NoteItem>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NotesSnapshot {
    pub ready: bool,
    pub saving: bool,
    pub model: Option<NotesModel>,
    pub error: String,
    pub warning: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimerModel {
    pub version: i64,
    pub status: String,
    pub duration_ms: i64,
    pub remaining_ms: i64,
    pub deadline_ms: Option<i64>,
    pub finished_at_ms: Option<i64>,
}

impl Default for TimerModel {
    fn default() -> Self {
        Self {
            version: 1,
            status: "idle".to_string(),
            duration_ms: 1_500_000,
            remaining_ms: 1_500_000,
            deadline_ms: None,
            finished_at_ms: None,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TimerSnapshot {
    pub ready: bool,
    pub timer: TimerModel,
    pub error: String,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct StopwatchLap {
    pub index: i64,
    pub total_ms: i64,
    pub split_ms: i64,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StopwatchModel {
    pub version: i64,
    pub status: String,
    pub elapsed_ms: i64,
    pub started_at_ms: Option<i64>,
    #[serde(deserialize_with = "default_vec")]
    pub laps: Vec<StopwatchLap>,
}

impl Default for StopwatchModel {
    fn default() -> Self {
        Self {
            version: 1,
            status: "idle".to_string(),
            elapsed_ms: 0,
            started_at_ms: None,
            laps: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StopwatchSnapshot {
    pub ready: bool,
    pub stopwatch: StopwatchModel,
    pub error: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CalcHistoryItem {
    pub expression: String,
    pub result: String,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CalcSnapshot {
    pub expression: String,
    pub result: String,
    pub error: String,
    #[serde(deserialize_with = "default_vec")]
    pub history: Vec<CalcHistoryItem>,
    pub request_id: String,
}

impl Default for CalcSnapshot {
    fn default() -> Self {
        Self {
            expression: String::new(),
            result: "0".to_string(),
            error: String::new(),
            history: Vec::new(),
            request_id: String::new(),
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HotspotState {
    pub available: bool,
    pub on: Option<bool>,
    pub ssid: String,
    pub desired_ssid: String,
    pub iface: String,
    pub gateway: String,
    pub band: Option<String>,
    pub desired_band: String,
    pub desired_ssid_known: bool,
    pub desired_band_known: bool,
    pub pending: Option<bool>,
    pub clients: Option<i64>,
    pub busy: bool,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub operation_warning: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WindowEntry {
    pub id: String,
    pub title: String,
    pub app_id: String,
    pub workspace_id: Option<String>,
    pub focused: bool,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkspaceEntry {
    pub id: String,
    pub idx: i64,
    pub name: Option<String>,
    pub output: Option<String>,
    pub is_active: bool,
    pub is_focused: bool,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SystemSnapshot {
    pub loading: bool,
    pub hotspot: HotspotState,
    #[serde(deserialize_with = "default_vec")]
    pub windows: Vec<WindowEntry>,
    #[serde(deserialize_with = "default_vec")]
    pub workspaces: Vec<WorkspaceEntry>,
    pub windows_error: Option<String>,
}

impl Default for SystemSnapshot {
    fn default() -> Self {
        Self {
            loading: true,
            hotspot: HotspotState::default(),
            windows: Vec::new(),
            workspaces: Vec::new(),
            windows_error: None,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Preferences {
    pub tab: String,
    pub dark_theme: bool,
    pub reduced_motion: bool,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            tab: "home".to_string(),
            dark_theme: false,
            reduced_motion: false,
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConfigSnapshot {
    pub panel_width: i32,
    pub default_tab: String,
    pub remember_last_tab: bool,
    pub timer_default_minutes: i32,
    #[serde(deserialize_with = "default_vec")]
    pub timer_presets: Vec<i32>,
    pub confirm_window_close: bool,
    pub hotspot_default_ssid: String,
    pub hotspot_default_band: String,
    pub refresh_seconds: i32,
    pub editor_command: String,
    pub reduced_motion: bool,
}

impl Default for ConfigSnapshot {
    fn default() -> Self {
        Self {
            panel_width: 450,
            default_tab: "home".to_string(),
            remember_last_tab: true,
            timer_default_minutes: 25,
            timer_presets: vec![5, 15, 25, 60],
            confirm_window_close: true,
            hotspot_default_ssid: String::new(),
            hotspot_default_band: "bg".to_string(),
            refresh_seconds: 3,
            editor_command: String::new(),
            reduced_motion: false,
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Feedback {
    pub sequence: i64,
    pub ok: bool,
    pub message: String,
    pub scope: String,
    pub at: i64,
    pub hotspot_action: Option<String>,
    pub window_action: Option<String>,
    pub window_id: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ControlState {
    pub serial: i64,
    pub visible: bool,
    pub page: String,
    pub reduced_motion: bool,
    pub quit: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AppState {
    pub notes: NotesSnapshot,
    pub timer: TimerSnapshot,
    pub stopwatch: StopwatchSnapshot,
    pub system: SystemSnapshot,
    pub calc: CalcSnapshot,
    pub preferences: Preferences,
    pub config: ConfigSnapshot,
    pub feedback: Option<Feedback>,
}

pub fn clean_text(value: &str, limit: usize) -> String {
    value
        .chars()
        .map(|c| {
            let code = c as u32;
            if code < 0x20 || (0x7f..=0x9f).contains(&code) {
                ' '
            } else {
                c
            }
        })
        .take(limit)
        .collect()
}

pub fn valid_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 20
        && value.bytes().all(|b| b.is_ascii_digit())
        && (value.len() < 20 || value <= "18446744073709551615")
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}
