use std::cell::Cell;
use std::collections::HashSet;
use std::ffi::CString;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::palette::user_cache_dir;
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

pub enum AsyncResult {
    Helper { id: u64, value: Value },
}

pub struct Bridge {
    pub bridge_dir: PathBuf,
    pub instance: String,
    pub helper_path: PathBuf,
    pub check_only: bool,
    sequence: Cell<u64>,
    last_control: Cell<i64>,
    exiting: Cell<bool>,
    helper_seq: Cell<u64>,
    result_tx: Sender<AsyncResult>,
    result_rx: Mutex<Receiver<AsyncResult>>,
    wake_fn: Arc<dyn Fn() + Send + Sync>,
}

impl Bridge {
    pub fn new(
        bridge_dir: PathBuf,
        instance: String,
        helper_path: PathBuf,
        check_only: bool,
        wake_fn: Arc<dyn Fn() + Send + Sync>,
    ) -> Arc<Self> {
        let (result_tx, result_rx) = mpsc::channel();
        Arc::new(Self {
            bridge_dir,
            instance,
            helper_path,
            check_only,
            sequence: Cell::new(0),
            last_control: Cell::new(-1),
            exiting: Cell::new(false),
            helper_seq: Cell::new(0),
            result_tx,
            result_rx: Mutex::new(result_rx),
            wake_fn,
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

    pub fn send_empty(&self, action: &str) -> bool {
        self.send(action, Map::new())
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

    pub fn run_helper(&self, args: &[&str], timeout_ms: u64) -> Option<u64> {
        let id = self.helper_seq.get().wrapping_add(1);
        self.helper_seq.set(id);
        let first = args.first().copied().unwrap_or("");
        if self.check_only || !matches!(first, "prepare-request" | "discard-request" | "reveal") {
            let _ = self.result_tx.send(AsyncResult::Helper {
                id,
                value: json!({"ok": false, "message": "不支持的界面辅助操作"}),
            });
            (self.wake_fn)();
            return Some(id);
        }
        let helper = self.helper_path.clone();
        let owned_args: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
        let tx = self.result_tx.clone();
        let wake = Arc::clone(&self.wake_fn);
        thread::spawn(move || {
            let mut cmd = Command::new("python3");
            cmd.arg(helper)
                .args(owned_args)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::null());
            let mut child = match cmd.spawn() {
                Ok(c) => c,
                Err(_) => {
                    let _ = tx.send(AsyncResult::Helper {
                        id,
                        value: json!({"ok": false, "message": "无法启动辅助工具"}),
                    });
                    wake();
                    return;
                }
            };
            let stdout = child.stdout.take();
            let reader = thread::spawn(move || {
                let mut buf = Vec::new();
                if let Some(s) = stdout {
                    let _ = s.take((MAX_HELPER_BYTES + 1) as u64).read_to_end(&mut buf);
                }
                buf
            });
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            let mut timed_out = false;
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() >= deadline => {
                        timed_out = true;
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                    Ok(None) => thread::sleep(Duration::from_millis(15)),
                    Err(_) => break,
                }
            }
            let out = reader.join().unwrap_or_default();
            let value = if timed_out {
                json!({"ok": false, "message": "辅助工具超时"})
            } else if out.len() <= MAX_HELPER_BYTES {
                serde_json::from_slice::<Value>(&out)
                    .ok()
                    .filter(Value::is_object)
                    .unwrap_or_else(|| json!({"ok": false, "message": "辅助工具未返回有效结果"}))
            } else {
                json!({"ok": false, "message": "辅助工具输出过大"})
            };
            let _ = tx.send(AsyncResult::Helper { id, value });
            wake();
        });
        Some(id)
    }

    pub fn drain_results(&self) -> Vec<AsyncResult> {
        let mut out = Vec::new();
        if let Ok(rx) = self.result_rx.lock() {
            while let Ok(item) = rx.try_recv() {
                out.push(item);
            }
        }
        out
    }
}

pub fn expected_private_dir() -> PathBuf {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(user_cache_dir);
    runtime.join("noctalia-tide-sidebar")
}

pub fn is_valid_request_name(name: &str) -> bool {
    let Some(rest) = name
        .strip_prefix("request-")
        .and_then(|s| s.strip_suffix(".json"))
    else {
        return false;
    };
    rest.len() == 32
        && rest
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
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

pub struct InotifyWatcher {
    fd: i32,
    bridge_wd: i32,
    palette_wd: i32,
    palette_name: String,
}

impl InotifyWatcher {
    pub fn new(bridge_dir: &Path, palette_file: &Path) -> Option<Self> {
        let fd = unsafe { libc::inotify_init1(libc::IN_NONBLOCK | libc::IN_CLOEXEC) };
        if fd < 0 {
            return None;
        }
        let mask = libc::IN_CLOSE_WRITE | libc::IN_MOVED_TO | libc::IN_CREATE | libc::IN_ATTRIB;
        let bridge_c = CString::new(bridge_dir.as_os_str().as_bytes()).ok()?;
        let bridge_wd = unsafe { libc::inotify_add_watch(fd, bridge_c.as_ptr(), mask) };
        let (palette_wd, palette_name) = match (
            palette_file.parent(),
            palette_file.file_name().and_then(|s| s.to_str()),
        ) {
            (Some(parent), Some(name)) => {
                if let Ok(c) = CString::new(parent.as_os_str().as_bytes()) {
                    let wd = unsafe { libc::inotify_add_watch(fd, c.as_ptr(), mask) };
                    (wd, name.to_string())
                } else {
                    (-1, String::new())
                }
            }
            _ => (-1, String::new()),
        };
        Some(Self {
            fd,
            bridge_wd,
            palette_wd,
            palette_name,
        })
    }

    pub fn fd(&self) -> i32 {
        self.fd
    }

    pub fn read_events(&self) -> (Vec<String>, bool) {
        let mut buf = [0u8; 8192];
        let mut dirty = HashSet::new();
        let mut palette_changed = false;
        loop {
            let n = unsafe { libc::read(self.fd, buf.as_mut_ptr().cast(), buf.len()) };
            if n <= 0 {
                break;
            }
            let n = n as usize;
            let mut offset = 0usize;
            while offset + std::mem::size_of::<libc::inotify_event>() <= n {
                let ev = unsafe {
                    std::ptr::read_unaligned(buf.as_ptr().add(offset) as *const libc::inotify_event)
                };
                let name_start = offset + std::mem::size_of::<libc::inotify_event>();
                let name_end = (name_start + ev.len as usize).min(n);
                let name_bytes = &buf[name_start..name_end];
                let nul = name_bytes
                    .iter()
                    .position(|b| *b == 0)
                    .unwrap_or(name_bytes.len());
                if let Ok(name) = std::str::from_utf8(&name_bytes[..nul]) {
                    if ev.wd == self.bridge_wd {
                        if let Some(stem) = name.strip_suffix(".json")
                            && CHANNELS.contains(&stem)
                        {
                            dirty.insert(stem.to_string());
                        }
                    } else if ev.wd == self.palette_wd && name == self.palette_name {
                        palette_changed = true;
                    }
                }
                offset = name_end;
            }
        }
        let mut names: Vec<String> = dirty.into_iter().collect();
        names.sort_by_key(|n| if n == "control" { 1 } else { 0 });
        (names, palette_changed)
    }
}

impl Drop for InotifyWatcher {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                libc::close(self.fd);
            }
        }
    }
}

pub fn clipboard_set(text: &str) -> bool {
    let owned = text.to_string();
    thread::spawn(move || {
        let mut child = match Command::new("wl-copy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            Ok(c) => c,
            Err(_) => return,
        };
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(owned.as_bytes());
        }
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) if Instant::now() >= deadline => {
                    let _ = child.kill();
                    let _ = child.wait();
                    break;
                }
                Ok(None) => thread::sleep(Duration::from_millis(10)),
            }
        }
    });
    true
}

fn clipboard_get_bounded(timeout: Duration) -> Option<String> {
    let mut child = Command::new("wl-paste")
        .arg("--no-newline")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take();
    let reader = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(s) = stdout {
            let _ = s.take((MAX_HELPER_BYTES + 1) as u64).read_to_end(&mut buf);
        }
        buf
    });
    let deadline = Instant::now() + timeout;
    let mut status = None;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                status = Some(st);
                break;
            }
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    let out = reader.join().ok()?;
    if !status?.success() || out.len() > MAX_HELPER_BYTES {
        return None;
    }
    String::from_utf8(out).ok()
}

pub fn clipboard_get() -> Option<String> {
    clipboard_get_bounded(Duration::from_millis(500))
}

pub fn clipboard_clear_if_matches(expected: &str) {
    if expected.is_empty() {
        return;
    }
    let target = expected.to_string();
    thread::spawn(move || {
        if clipboard_get_bounded(Duration::from_millis(1500)).as_deref() == Some(target.as_str()) {
            let _ = clipboard_set("");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_request_validation_enforces_exact_name_and_mode() {
        let dir = std::env::temp_dir().join(format!("tide-cpui-bridge-test-{}", std::process::id()));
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

        assert!(write_private_request_in(
            path.to_str().unwrap(),
            &dir,
            &json!({"band": "a"})
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), r#"{"band":"a"}"#);

        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(!write_private_request_in(
            path.to_str().unwrap(),
            &dir,
            &json!({"band": "bg"})
        ));

        assert!(!is_valid_request_name("request-ABCDEF.json"));
        assert!(!write_private_request_in("/tmp/other.json", &dir, &json!({})));

        let _ = fs::remove_dir_all(&dir);
    }
}
