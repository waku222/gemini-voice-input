//! HUD に何を出すかを1か所で決める（3者レビュー A9）
//!
//! 以前は口述のタスクがそれぞれ HUD の文字列を直接書いていたので、
//! 捨てた口述の「録音中…」が残ったり、前の口述の「待機中」が録音中の表示を上書きしたりした。
//! ここでは口述ごとの状態を持ち、次の優先順で1つだけ出す:
//! 1. 録音中の口述の状態
//! 2. 終わっていない口述のうち番号の最も若いものの状態
//! 3. 直近の知らせ（失敗など。次に何か始まれば消す）
//! 4. 土台の文言（待機中・キー監視の状態）
//!
//! 窓を出すかどうか（[`Mode`]）もここで決める。Electron 版（electron/main.ts の applyHudVisibility）に
//! 倣い、口述の間だけ出し、待機に戻ったら引っ込める（2026-12-15）。
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

type Show = Box<dyn Fn(&str, Mode) + Send + Sync>;
type Level = Box<dyn Fn(f32) + Send + Sync>;

/// 音量メーターの下限と上限（dBFS）。この間を 0〜1 に伸ばす（Electron 版の hooks/useRecorder.ts と同じ）
const LEVEL_FLOOR_DB: f32 = -60.0;
const LEVEL_CEIL_DB: f32 = -12.0;

/// 100ms ぶんの rms をメーターの 0〜1 にする。振幅のままだと小さい声がほとんど動かないので dBFS に直す
pub fn meter(rms: f32) -> f32 {
    if rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10();
    ((db - LEVEL_FLOOR_DB) / (LEVEL_CEIL_DB - LEVEL_FLOOR_DB)).clamp(0.0, 1.0)
}

/// 窓の出し方
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// 録音中。出し続け、音量メーターを動かす
    Recording,
    /// 口述中（確定待ち・貼り付け）。出し続ける
    Busy,
    /// 手当ての要る状態（キー監視を張れない等）。出し続ける
    Alert,
    /// 失敗などの知らせ。読めるだけ出してから引っ込める
    Notice,
    /// 待機中。引っ込める
    Idle,
}

pub struct Board {
    show: Show,
    level: Level,
    inner: Mutex<Inner>,
}

#[derive(Default)]
struct Inner {
    base: String,
    /// 土台の文言が手当ての要る状態か（待機中・起動直後は false）
    base_alert: bool,
    recording: Option<u64>,
    active: BTreeMap<u64, String>,
    notice: Option<String>,
    shown: Option<(String, Mode)>,
}

/// トレイ・履歴の窓に出す短い文言。録音中・確定待ちは話した文字ではなく状態名にする
pub fn short_label(text: &str, mode: Mode) -> String {
    match mode {
        Mode::Recording => "録音中…".to_string(),
        Mode::Busy if text == "貼り付け中…" => text.to_string(),
        Mode::Busy => "確定待ち…".to_string(),
        _ => text.to_string(),
    }
}

impl Inner {
    fn text(&self) -> &str {
        if let Some(seq) = self.recording {
            return self.active.get(&seq).map(String::as_str).unwrap_or("録音中…");
        }
        if let Some(t) = self.active.values().next() {
            return t;
        }
        self.notice.as_deref().unwrap_or(&self.base)
    }

    fn mode(&self) -> Mode {
        if self.recording.is_some() {
            Mode::Recording
        } else if !self.active.is_empty() {
            Mode::Busy
        } else if self.base_alert {
            Mode::Alert
        } else if self.notice.is_some() {
            Mode::Notice
        } else {
            Mode::Idle
        }
    }
}

impl Board {
    pub fn new(
        base: &str,
        show: impl Fn(&str, Mode) + Send + Sync + 'static,
        level: impl Fn(f32) + Send + Sync + 'static,
    ) -> Arc<Self> {
        let inner = Inner { base: base.to_string(), ..Default::default() };
        Arc::new(Board { show: Box::new(show), level: Box::new(level), inner: Mutex::new(inner) })
    }

    /// 口述 seq の 100ms ぶんの音量（rms）。録音中の口述のものだけメーターに出す
    pub fn level(&self, seq: u64, rms: f32) {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.recording == Some(seq) {
            (self.level)(meter(rms));
        }
    }

    fn update(&self, f: impl FnOnce(&mut Inner)) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut inner);
        let now = (inner.text().to_string(), inner.mode());
        if inner.shown.as_ref() != Some(&now) {
            (self.show)(&now.0, now.1);
            inner.shown = Some(now);
        }
    }

    /// 土台の文言（待機中）。窓は引っ込める
    pub fn set_base(&self, text: &str) {
        self.update(|i| {
            i.base = text.to_string();
            i.base_alert = false;
        });
    }

    /// 土台の文言のうち、手当ての要る状態（キー監視を張れない等）。窓を出し続ける
    pub fn set_alert(&self, text: &str) {
        self.update(|i| {
            i.base = text.to_string();
            i.base_alert = true;
        });
    }

    /// 録音中の口述（無ければ None）
    pub fn recording(&self, seq: Option<u64>) {
        self.update(|i| i.recording = seq);
    }

    /// 口述 seq の状態（録音中…・仮結果・確定待ち…・貼り付け中…）
    pub fn set(&self, seq: u64, text: &str) {
        self.update(|i| {
            i.active.insert(seq, text.to_string());
            i.notice = None;
        });
    }

    /// 口述 seq が終わった。知らせがあれば残す（二度呼んでもよい）
    pub fn done(&self, seq: u64, notice: Option<&str>) {
        self.update(|i| {
            i.active.remove(&seq);
            if i.recording == Some(seq) {
                i.recording = None;
            }
            if let Some(n) = notice {
                i.notice = Some(n.to_string());
            }
        });
    }

    /// 口述に結びつかない知らせ
    pub fn notice(&self, text: &str) {
        self.update(|i| i.notice = Some(text.to_string()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Log = Arc<Mutex<Vec<(String, Mode)>>>;

    fn board() -> (Arc<Board>, Log) {
        let log: Log = Arc::new(Mutex::new(Vec::new()));
        let l = log.clone();
        let b = Board::new("待機中", move |t, m| l.lock().unwrap().push((t.to_string(), m)), |_| {});
        (b, log)
    }

    fn last(log: &Log) -> String {
        log.lock().unwrap().last().map(|(t, _)| t.clone()).unwrap_or_default()
    }

    fn mode(log: &Log) -> Mode {
        log.lock().unwrap().last().map(|(_, m)| *m).unwrap_or(Mode::Idle)
    }

    #[test]
    fn 捨てた口述の録音中は残らない() {
        let (b, log) = board();
        b.set(1, "録音中…");
        b.recording(Some(1));
        assert_eq!(last(&log), "録音中…");
        b.recording(None);
        b.done(1, None);
        assert_eq!(last(&log), "待機中");
    }

    #[test]
    fn 前の口述が終わっても録音中の表示を上書きしない() {
        let (b, log) = board();
        b.set(1, "確定待ち…");
        b.set(2, "録音中…");
        b.recording(Some(2));
        b.set(1, "貼り付け中…");
        b.done(1, None);
        assert_eq!(last(&log), "録音中…");
        b.set(2, "こんにちは");
        assert_eq!(last(&log), "こんにちは");
    }

    #[test]
    fn 失敗の知らせは次の口述が始まるまで残る() {
        let (b, log) = board();
        b.set(1, "確定待ち…");
        b.done(1, Some("文字起こしに失敗しました"));
        assert_eq!(last(&log), "文字起こしに失敗しました");
        b.set(2, "録音中…");
        b.recording(Some(2));
        assert_eq!(last(&log), "録音中…");
        b.recording(None);
        b.done(2, None);
        assert_eq!(last(&log), "待機中");
    }

    #[test]
    fn 同じ文言は二度描かない() {
        let (b, log) = board();
        b.set_base("待機中");
        b.notice("待機中");
        // 文言が同じでも、待機中から知らせに変われば窓の出し方が違うので1回描く
        assert_eq!(log.lock().unwrap().len(), 2);
        b.notice("待機中");
        assert_eq!(log.lock().unwrap().len(), 2);
    }

    #[test]
    fn 口述の間だけ窓を出す() {
        let (b, log) = board();
        b.set_base("待機中");
        assert_eq!(mode(&log), Mode::Idle);
        b.set(1, "録音中…");
        b.recording(Some(1));
        assert_eq!(mode(&log), Mode::Recording);
        b.recording(None);
        b.set(1, "確定待ち…");
        assert_eq!(mode(&log), Mode::Busy);
        b.done(1, None);
        assert_eq!(mode(&log), Mode::Idle);
    }

    #[test]
    fn メーターは_dbfs_で伸ばす() {
        assert_eq!(meter(0.0), 0.0);
        assert_eq!(meter(0.001), 0.0); // -60dB
        assert!((meter(0.0029) - 0.19).abs() < 0.01); // 「はい」と小さく言ったときの最大
        assert!((meter(0.0316) - 0.625).abs() < 0.01); // -30dB
        assert_eq!(meter(0.5), 1.0);
    }

    #[test]
    fn メーターは録音中の口述だけ動かす() {
        let seen = Arc::new(Mutex::new(Vec::new()));
        let s = seen.clone();
        let b = Board::new("待機中", |_, _| {}, move |v| s.lock().unwrap().push(v));
        b.set(1, "確定待ち…");
        b.set(2, "録音中…");
        b.recording(Some(2));
        b.level(1, 0.1);
        b.level(2, 0.1);
        assert_eq!(seen.lock().unwrap().len(), 1);
    }

    #[test]
    fn 失敗の知らせは引っ込める前提で出す() {
        let (b, log) = board();
        b.set(1, "確定待ち…");
        b.done(1, Some("文字起こしに失敗しました"));
        assert_eq!(mode(&log), Mode::Notice);
    }

    #[test]
    fn 手当ての要る状態は出し続け_直れば引っ込める() {
        let (b, log) = board();
        b.set_alert("アクセシビリティの許可を待っています");
        assert_eq!(mode(&log), Mode::Alert);
        b.set_base("待機中");
        assert_eq!((last(&log), mode(&log)), ("待機中".to_string(), Mode::Idle));
    }
}
