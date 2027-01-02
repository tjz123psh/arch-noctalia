use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk::gio;
use gtk::glib;
use gtk::prelude::*;
use serde_json::{Map, Value, json};

use crate::transport::{DEFAULT_LIMIT_BYTES, encode_packets};

pub const CHANNELS: &[&str] = &[
    "notes",
    "timer",
    "stopwatch",
    "system",
    "calc",
    "preferences",
    "feedback",
    "control",
    "config",
];

pub const MAX_CHANNEL_BYTES: u64 = 16 * 1024 * 1024;
pub const MAX_HELPER_BYTES: usize = 1024 * 1024;

pub struct Bridge {
    pub bridge_dir: PathBuf,
    pub instance: String,
    pub helper_path: PathBuf,
    pub check_only: bool,
    sequence: Cell<u64>,
    last_control: Cell<i64>,
    exiting: Cell<bool>,
    helpers: RefCell<Vec<gio::Subprocess>>,
}

impl Bridge {
    pub fn new(bridge_dir: PathBuf, instance: String, helper_path: PathBuf, check_only: bool) -> Rc<Self> {
        Rc::new(Self {
            bridge_dir,
            instance,
            helper_path,
            check_only,
            sequence: Cell::new(0),
            last_control: Cell::new(-1),
            exiting: Cell::new(false),
            helpers: RefCell::new(Vec::new()),
        })
    }

    pub fn last_control(&self) -> i64 {
        self.last_control.get()
    }

    pub fn set_last_control(&self, serial: i64) {
        self.last_control.set(serial);
    }

    pub fn set_exiting(&self) {
        self.exiting.set(true);
    }

    pub fn is_exiting(&self) -> bool {
        self.exiting.get()
    }

    pub fn send(&self, action: &str, mut values: Map<String, Value>) -> bool {
        if self.check_only || self.exiting.get() {
            return false;
        }
        let seq = self.sequence.get().wrapping_add(1);
        self.sequence.set(seq);
        let packet_id = seq.to_string();
        let mut msg = Map::new();
        msg.insert("protocol".to_string(), json!(1));
        msg.insert("instance".to_string(), json!(self.instance));
        msg.insert("action".to_string(), json!(action));
        msg.insert("packetId".to_string(), json!(packet_id));
        msg.insert("requestId".to_string(), json!(packet_id));
        msg.insert("controlSerial".to_string(), json!(self.last_control.get()));
        msg.append(&mut values);
        let frames = match encode_packets(&Value::Object(msg), DEFAULT_LIMIT_BYTES) {
            Ok(f) => f,
            Err(_) => return false,
        };
        let stdout = io::stdout();
        let mut lock = stdout.lock();
        for frame in frames {
            if writeln!(lock, "{frame}").is_err() {
                return false;
            }
        }
        lock.flush().is_ok()
    }

    pub fn read_channel_file(&self, name: &str) -> Option<Value> {
        let path = self.bridge_dir.join(format!("{name}.json"));
        let meta = fs::metadata(&path).ok()?;
        if !meta.is_file() || meta.len() > MAX_CHANNEL_BYTES {
            return None;
        }
        let mut bytes = Vec::with_capacity(meta.len().min(65536) as usize);
        fs::File::open(&path)
            .ok()?
            .take(MAX_CHANNEL_BYTES + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if (bytes.len() as u64) > MAX_CHANNEL_BYTES {
            return None;
        }
        serde_json::from_slice(&bytes).ok()
    }

    pub fn run_helper<F>(self: &Rc<Self>, args: &[&str], timeout_ms: u64, callback: F)
    where
        F: FnOnce(Value) + 'static,
    {
        if self.check_only {
            callback(json!({"ok": false, "message": "检查模式不执行系统操作"}));
            return;
        }
        let Some(first) = args.first() else {
            callback(json!({"ok": false, "message": "不支持的界面辅助操作"}));
            return;
        };
        if !matches!(*first, "prepare-request" | "discard-request" | "reveal") {
            callback(json!({"ok": false, "message": "不支持的界面辅助操作"}));
            return;
        }
        let mut argv_refs: Vec<&std::ffi::OsStr> = Vec::with_capacity(args.len() + 2);
        argv_refs.push(std::ffi::OsStr::new("python3"));
        argv_refs.push(self.helper_path.as_os_str());
        for a in args {
            argv_refs.push(std::ffi::OsStr::new(*a));
        }
        let proc = match gio::Subprocess::newv(
            &argv_refs,
            gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
        ) {
            Ok(p) => p,
            Err(_) => {
                callback(json!({"ok": false, "message": "无法启动辅助工具"}));
                return;
            }
        };
        self.helpers.borrow_mut().push(proc.clone());
        let timed_out = Rc::new(Cell::new(false));
        let proc_timeout = proc.clone();
        let timed_out_flag = Rc::clone(&timed_out);
        let timer = Rc::new(RefCell::new(Some(glib::timeout_add_local_once(
            Duration::from_millis(timeout_ms),
            move || {
                timed_out_flag.set(true);
                proc_timeout.force_exit();
            },
        ))));
        let me = Rc::clone(self);
        let proc_for_remove = proc.clone();
        proc.communicate_utf8_async(None::<String>, gio::Cancellable::NONE, move |res| {
            if let Some(id) = timer.borrow_mut().take() {
                id.remove();
            }
            me.helpers.borrow_mut().retain(|p| p != &proc_for_remove);
            if timed_out.get() {
                callback(json!({"ok": false, "message": "辅助工具超时"}));
                return;
            }
            match res {
                Ok((Some(out), _)) if out.len() <= MAX_HELPER_BYTES => {
                    let parsed = serde_json::from_str::<Value>(&out).unwrap_or_else(|_| {
                        json!({"ok": false, "message": "辅助工具未返回有效结果"})
                    });
                    if parsed.is_object() {
                        callback(parsed);
                    } else {
                        callback(json!({"ok": false, "message": "辅助工具未返回有效结果"}));
                    }
                }
                _ => callback(json!({"ok": false, "message": "辅助工具未完成操作"})),
            }
        });
    }

    pub fn kill_helpers(&self) {
        for proc in self.helpers.borrow_mut().drain(..) {
            proc.force_exit();
        }
    }
}

pub fn expected_private_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| gtk::glib::user_cache_dir());
    runtime.join("noctalia-tide-sidebar")
}

pub fn is_valid_request_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("request-").and_then(|s| s.strip_suffix(".json")) else {
        return false;
    };
    rest.len() == 32 && rest.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn write_private_request(path_str: &str, payload: &Value) -> bool {
    write_private_request_in(path_str, &expected_private_dir(), payload)
}

pub fn write_private_request_in(path_str: &str, expected_dir: &Path, payload: &Value) -> bool {
    let path = Path::new(path_str);
    if !path.is_absolute() || path.parent() != Some(expected_dir) {
        return false;
    }
    let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    if !is_valid_request_name(name) {
        return false;
    }
    let mut file = match OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(f) => f,
        Err(_) => return false,
    };
    let Ok(meta) = file.metadata() else {
        return false;
    };
    let my_uid = unsafe { libc::geteuid() };
    if !meta.file_type().is_file()
        || meta.uid() != my_uid
        || (meta.permissions().mode() & 0o777) != 0o600
        || meta.nlink() != 1
    {
        return false;
    }
    let Ok(bytes) = serde_json::to_vec(payload) else {
        return false;
    };
    if file.set_len(0).is_err() || file.write_all(&bytes).is_err() || file.flush().is_err() {
        return false;
    }
    true
}

pub fn watch_bridge<F>(bridge_dir: &Path, on_dirty: F) -> Result<gio::FileMonitor, glib::Error>
where
    F: Fn(Vec<String>) + 'static,
{
    let dir = gio::File::for_path(bridge_dir);
    let monitor = dir.monitor_directory(gio::FileMonitorFlags::WATCH_MOVES, gio::Cancellable::NONE)?;
    let dirty: Rc<RefCell<HashSet<String>>> = Rc::new(RefCell::new(HashSet::new()));
    let pending: Rc<Cell<bool>> = Rc::new(Cell::new(false));
    let on_dirty = Rc::new(on_dirty);
    let dirty_cb = Rc::clone(&dirty);
    let pending_cb = Rc::clone(&pending);
    let on_dirty_cb = Rc::clone(&on_dirty);
    monitor.connect_changed(move |_mon, file, other, _event| {
        let mut set = dirty_cb.borrow_mut();
        for item in [other, Some(file)].into_iter().flatten() {
            if let Some(base) = item.basename().and_then(|s| s.to_str().map(str::to_owned)) {
                if let Some(stem) = base.strip_suffix(".json") {
                    if CHANNELS.contains(&stem) {
                        set.insert(stem.to_string());
                    }
                }
            }
        }
        if !set.is_empty() && !pending_cb.get() {
            pending_cb.set(true);
            let d = Rc::clone(&dirty_cb);
            let p = Rc::clone(&pending_cb);
            let cb = Rc::clone(&on_dirty_cb);
            glib::idle_add_local_once(move || {
                p.set(false);
                let mut names: Vec<String> = d.borrow_mut().drain().collect();
                names.sort_by_key(|n| if n == "control" { 1 } else { 0 });
                if !names.is_empty() {
                    cb(names);
                }
            });
        }
    });
    Ok(monitor)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_request_validation_enforces_exact_name_and_mode() {
        let dir = std::env::temp_dir().join(format!("tide-bridge-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let name = format!("request-{}.json", "a1b2c3d4".repeat(4));
        let path = dir.join(&name);
        let mut f = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        f.write_all(b"{}").unwrap();
        drop(f);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

        assert!(write_private_request_in(path.to_str().unwrap(), &dir, &json!({"band": "a"})));
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"band":"a"}"#);

        // Wrong permissions must fail closed.
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!write_private_request_in(path.to_str().unwrap(), &dir, &json!({"band": "bg"})));

        // Wrong filename or directory must fail closed.
        assert!(!is_valid_request_name("request-ABCDEF.json"));
        assert!(!write_private_request_in("/tmp/other.json", &dir, &json!({})));

        let _ = fs::remove_dir_all(&dir);
    }
}
