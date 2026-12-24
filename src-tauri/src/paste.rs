//! 貼り付け（②）。クリップボードに書いて Cmd+V を送り、少しあとで元の中身に戻す
//!
//! Cmd+V の送り方は2通り（VOICE_INPUT_PASTE で選ぶ。2026-12-16 に osascript で正式版とした）:
//! - `osascript`（既定。今の Electron 版と同じ）… System Events に keystroke させる。
//!   オートメーションの許可が要る
//! - `cgevent` … CGEvent を HID に流す。アクセシビリティの許可だけで済む見込み
//!
//! 3者レビュー（2026-12-14）を受けて、貼り付けは1本の担当（[`Paster`] のスレッド）にまとめた:
//! - 元の中身の退避は、続けて貼るあいだ最初の1回だけ。列が途切れてから1回だけ戻す（A1。
//!   以前は2回目が1回目の口述文を「元の中身」として退避し、元のコピーを失った）
//! - 前の Cmd+V から間を空けてから次を書く（A1。貼り付け先の読みが遅いと二重になる）
//! - 全項目を型ごとに退避して戻す（A2。clipboard.rs）
//! - 書いてから Cmd+V までに別のコピーが入ったら貼らない（A3）
//! - 押したときと前面アプリが変わっていたら貼らず、クリップボードに残す（A4）
//! - osascript に上限時間を置く（A7。止まると以後の口述が貼られない）
//!
//! 2026-12-15: 「エンター」の Return キーも同じ担当が送る（actions.rs の列を順に実行する）。
//! 貼り付けとキーの順序が崩れず、離した直後の短い押下の Enter も前の口述の貼り付けの後に回る。
use crate::actions::Action;
use crate::clipboard::{self, Snapshot};
use crate::log;
use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2_app_kit::{NSPasteboard, NSPasteboardTypeString};
use objc2_foundation::NSString;
use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

/// 書いてから Cmd+V を送るまで
const PASTE_DELAY: Duration = Duration::from_millis(50);
/// osascript が終わるまでの上限
const OSASCRIPT_TIMEOUT: Duration = Duration::from_secs(3);
/// kVK_ANSI_V。JIS 配列でも V は 9
const KEY_V: u16 = 9;
/// kVK_Return
const KEY_RETURN: u16 = 36;
/// キーを送ってから次の操作に移るまでの間（前の操作の反映を待つ。Electron 版の KEY_SETTLE_MS と同じ）
const KEY_SETTLE: Duration = Duration::from_millis(30);

#[derive(Debug, Clone, Copy)]
pub enum Method {
    Osascript,
    CgEvent,
}

impl Method {
    pub fn from_env() -> Self {
        match std::env::var("VOICE_INPUT_PASTE").as_deref() {
            Ok("cgevent") => Method::CgEvent,
            _ => Method::Osascript,
        }
    }

    /// Cmd+V のあと、貼り付け先が読み終えるのを待つ時間（次の書き込み・書き戻しまでの間）。
    /// osascript は終わるまでの時間が余白になるが、CGEvent は送ってすぐ戻るので長めにとる（B4）
    fn settle(self) -> Duration {
        match self {
            Method::Osascript => Duration::from_millis(150),
            Method::CgEvent => Duration::from_millis(400),
        }
    }
}

struct Request {
    actions: Vec<Action>,
    target: Option<i32>,
    reply: tokio::sync::oneshot::Sender<Result<(), String>>,
}

/// 貼り付けの担当。複製して口述のタスクへ渡す
#[derive(Clone)]
pub struct Paster {
    tx: Sender<Request>,
}

impl Paster {
    pub fn spawn(method: Method) -> Self {
        let (tx, rx) = channel::<Request>();
        std::thread::spawn(move || {
            let mut w = Worker { method, held: None, last_sent: None };
            loop {
                let req = match &w.held {
                    Some(h) => match rx.recv_timeout(h.restore_at.saturating_duration_since(Instant::now())) {
                        Ok(r) => Some(r),
                        Err(RecvTimeoutError::Timeout) => None,
                        Err(RecvTimeoutError::Disconnected) => break,
                    },
                    None => match rx.recv() {
                        Ok(r) => Some(r),
                        Err(_) => break,
                    },
                };
                objc2::rc::autoreleasepool(|_| match req {
                    None => w.restore(),
                    Some(r) => {
                        let result = w.run(&r.actions, r.target);
                        let _ = r.reply.send(result);
                    }
                });
            }
            objc2::rc::autoreleasepool(|_| w.restore());
        });
        Paster { tx }
    }

    /// 列を順に実行する（貼る・Return キーを送る）。target は押したときの前面アプリの pid。
    /// 失敗の文言は HUD にそのまま出せる形で返す
    pub async fn run(&self, actions: Vec<Action>, target: Option<i32>) -> Result<(), String> {
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.tx.send(Request { actions, target, reply }).map_err(|_| "貼り付けの担当が止まっています".to_string())?;
        rx.await.unwrap_or_else(|_| Err("貼り付けの担当が止まっています".into()))
    }
}

/// 戻す予定の元の中身
struct Held {
    saved: Snapshot,
    /// こちらが書いたあとの changeCount。違っていたら誰かが書いたので戻さない
    ours: isize,
    restore_at: Instant,
}

struct Worker {
    method: Method,
    held: Option<Held>,
    last_sent: Option<Instant>,
}

impl Worker {
    fn run(&mut self, actions: &[Action], target: Option<i32>) -> Result<(), String> {
        if actions.is_empty() {
            return Ok(());
        }
        // パスワード入力中は貼らない・キーも送らない（キー監視の通知が無い方式でも効くよう直前に尋ねる）
        if crate::permissions::secure_input() {
            log!("Paste", "パスワード入力中なので貼りません");
            return Err("パスワード入力中なので貼りませんでした（履歴に控えました）".into());
        }
        // 自分の窓（履歴）が前面のときに Cmd+V を送ると自分に貼り付く。貼らずにクリップボードに残す
        if clipboard::frontmost_pid() == Some(std::process::id() as i32) {
            log!("Paste", "自アプリが前面なので貼りません");
            let text = crate::actions::joined_text(actions);
            if text.trim().is_empty() {
                return Err("自アプリが前面なので、Return キーを送りませんでした".into());
            }
            self.held = None;
            write(&NSPasteboard::generalPasteboard(), &text)?;
            return Err("自アプリが前面なので、貼らずにクリップボードにコピーしました".into());
        }
        // 押したときと前面アプリが変わっていたら、貼らずにクリップボードに残す（キーも送らない）
        if let (Some(t), Some(n)) = (target, clipboard::frontmost_pid()) {
            if t != n {
                log!("Paste", "前面のアプリが変わったので貼りません（押したとき pid {t}、今 {n}）");
                let text = crate::actions::joined_text(actions);
                if text.trim().is_empty() {
                    return Err("前面のアプリが変わったので、Return キーを送りませんでした".into());
                }
                if self.held.take().is_some() {
                    log!("Paste", "元のクリップボードは戻しません（口述文を残すため）");
                }
                write(&NSPasteboard::generalPasteboard(), &text)?;
                return Err("前面のアプリが変わったので、貼らずにクリップボードに残しました".into());
            }
        }
        for (i, action) in actions.iter().enumerate() {
            if i > 0 {
                std::thread::sleep(KEY_SETTLE);
            }
            match action {
                Action::Text(text) => self.paste(text)?,
                Action::Return => self.key_return()?,
            }
        }
        Ok(())
    }

    /// Return キーを送る
    fn key_return(&mut self) -> Result<(), String> {
        // 前の Cmd+V を貼り付け先が読み終えるまで待つ（先に Return が届くと文の前で改行・送信される）
        if let Some(t) = self.last_sent {
            std::thread::sleep(KEY_SETTLE.saturating_sub(t.elapsed()));
        }
        let sent = match self.method {
            Method::Osascript => osascript("tell application \"System Events\" to key code 36"),
            Method::CgEvent => cgevent_key(KEY_RETURN, CGEventFlags::CGEventFlagNull),
        };
        sent.map_err(|e| {
            log!("Paste", "Return キーを送れませんでした（{:?}）: {e}", self.method);
            "Return キーの送出に失敗しました（アクセシビリティの許可を確かめてください）".to_string()
        })?;
        log!("Paste", "Return キーを送りました");
        Ok(())
    }

    fn paste(&mut self, text: &str) -> Result<(), String> {
        let pb = NSPasteboard::generalPasteboard();

        // 前の Cmd+V を貼り付け先が読み終えるまで、次を書かない
        if let Some(t) = self.last_sent {
            std::thread::sleep(self.method.settle().saturating_sub(t.elapsed()));
        }

        // 元の中身は最初の1回だけ退避する。こちらが書いたあとに誰かがコピーしていたら、それを新しい元とする
        let keep = matches!(&self.held, Some(h) if pb.changeCount() == h.ours);
        if !keep {
            let saved = Snapshot::take(&pb);
            log!("Paste", "元のクリップボードを退避しました（{}）", saved.describe());
            self.held = Some(Held { saved, ours: -1, restore_at: Instant::now() });
        }

        let ours = write(&pb, text)?;
        if let Some(h) = self.held.as_mut() {
            h.ours = ours;
            h.restore_at = Instant::now() + self.method.settle();
        }

        std::thread::sleep(PASTE_DELAY);
        if pb.changeCount() != ours {
            // 誰かがコピーした。その中身を貼ってしまわないよう、ここでやめる（戻しもしない）
            self.held = None;
            return Err("貼る直前にクリップボードが書き換わったので貼りませんでした".into());
        }

        let sent = match self.method {
            Method::Osascript => osascript("tell application \"System Events\" to keystroke \"v\" using command down"),
            Method::CgEvent => cgevent_key(KEY_V, CGEventFlags::CGEventFlagCommand),
        };
        if let Err(e) = sent {
            // 戻すと口述文を失うので、クリップボードに残す
            log!("Paste", "Cmd+V を送れませんでした（{:?}）: {e}", self.method);
            self.held = None;
            return Err("貼り付けに失敗（クリップボードに残しています）".into());
        }
        let sent_at = Instant::now();
        self.last_sent = Some(sent_at);
        if let Some(h) = self.held.as_mut() {
            h.restore_at = sent_at + self.method.settle();
        }
        Ok(())
    }

    /// 続けて貼るものが途切れたので、元の中身に戻す
    fn restore(&mut self) {
        let Some(h) = self.held.take() else { return };
        let pb = NSPasteboard::generalPasteboard();
        if pb.changeCount() != h.ours {
            log!("Paste", "クリップボードが書き換わっているので戻しません");
            return;
        }
        h.saved.restore(&pb);
    }
}

/// 履歴の窓の「コピー」（呼ぶ側で autoreleasepool に入れる）
pub fn copy(text: &str) -> Result<(), String> {
    write(&NSPasteboard::generalPasteboard(), text).map(|_| ())
}

/// 中身を消して文字列を書く。書いたあとの changeCount を返す
fn write(pb: &NSPasteboard, text: &str) -> Result<isize, String> {
    pb.clearContents();
    if !pb.setString_forType(&NSString::from_str(text), unsafe { NSPasteboardTypeString }) {
        return Err("クリップボードに書けませんでした".into());
    }
    Ok(pb.changeCount())
}

fn osascript(script: &str) -> Result<(), String> {
    let mut child = Command::new("/usr/bin/osascript")
        .args(["-e", script])
        .env_remove("GEMINI_API_KEY") // キーを子に継がせない（レビュー C2）
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let deadline = Instant::now() + OSASCRIPT_TIMEOUT;
    loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(status) if status.success() => return Ok(()),
            Some(_) => {
                let mut err = String::new();
                if let Some(mut s) = child.stderr.take() {
                    let _ = s.read_to_string(&mut err);
                }
                return Err(err.trim().to_string());
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!("osascript が {} 秒で終わりませんでした", OSASCRIPT_TIMEOUT.as_secs()));
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
}

fn cgevent_key(key: u16, flags: CGEventFlags) -> Result<(), String> {
    let source = CGEventSource::new(CGEventSourceStateID::HIDSystemState).map_err(|_| "CGEventSource を作れません")?;
    for down in [true, false] {
        let ev = CGEvent::new_keyboard_event(source.clone(), key, down).map_err(|_| "CGEvent を作れません")?;
        ev.set_flags(flags);
        ev.post(CGEventTapLocation::HID);
    }
    Ok(())
}
