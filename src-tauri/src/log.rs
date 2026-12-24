//! ログ。~/Library/Logs/VoiceInput/voice-input.log と標準エラーに書く（同じフォルダの main.log は Electron 版のもの）
//!
//! 大きくなったら voice-input.log.1 へ送り、1 世代だけ残す（レビュー C1。以前は際限なく伸びていた）。
//! 口述の中身はログに書かない。書くのは文字数だけ（[`chars`]）。
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

const FILE_NAME: &str = "voice-input.log";
/// これを超えたら 1 世代前へ送る
const MAX_BYTES: u64 = 2 * 1024 * 1024;

struct Sink {
    file: std::fs::File,
    written: u64,
}

static FILE: Mutex<Option<Sink>> = Mutex::new(None);

/// ログの置き場
pub fn dir() -> PathBuf {
    let home = std::env::var_os("HOME").unwrap_or_default();
    std::path::Path::new(&home).join("Library/Logs/VoiceInput")
}

fn path() -> PathBuf {
    dir().join(FILE_NAME)
}

fn open() -> Option<Sink> {
    let file = std::fs::OpenOptions::new().create(true).append(true).open(path()).ok()?;
    let written = file.metadata().map(|m| m.len()).unwrap_or(0);
    Some(Sink { file, written })
}

pub fn init() {
    let _ = std::fs::create_dir_all(dir());
    *lock() = open();
}

fn lock() -> std::sync::MutexGuard<'static, Option<Sink>> {
    FILE.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn write(tag: &str, message: &str) {
    let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let line = format!("{ms} [{tag}] {message}\n");
    eprint!("{line}");
    let mut guard = lock();
    if guard.as_ref().is_some_and(|s| s.written >= MAX_BYTES) {
        *guard = None;
        let _ = std::fs::rename(path(), dir().join(format!("{FILE_NAME}.1")));
        *guard = open();
    }
    if let Some(s) = guard.as_mut() {
        if s.file.write_all(line.as_bytes()).is_ok() {
            s.written += line.len() as u64;
        }
    }
}

/// 口述の中身の代わりにログへ書く文字数
pub fn chars(text: &str) -> String {
    format!("{} 文字", text.chars().count())
}

#[macro_export]
macro_rules! log {
    ($tag:expr, $($arg:tt)*) => { $crate::log::write($tag, &format!($($arg)*)) };
}
