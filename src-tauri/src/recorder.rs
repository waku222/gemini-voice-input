//! マイクの録音（①）。cpal で既定の入力から受け、モノラルの f32 を口述ごとの経路へ流す
//!
//! マイクの持ち方は2通り（VOICE_INPUT_MIC で選ぶ。2026-12-16 に always で正式版とした）:
//! - `always`（既定。今の Electron 版と同じ）… 起動時に開いて保持する。押してすぐ録れるが、
//!   メニューバーのマイクの点（オレンジ）が常に点く
//! - `press` … 押したときに開き、離したら閉じる。開くまでの間に話した語が欠けるおそれがある
//!
//! 16kHz への変換はコールバックではせず、受け取る側（dictate.rs）で行う。
//!
//! 3者レビュー A12: cpal の macOS 実装は、入力デバイスが外れたりレートが変わったりすると
//! ストリームを止めてエラーを知らせるだけで、付け替えはしない。そこで、エラーを受けたら印を付け、
//! 次に押したときに開き直す。既定のマイクが変わっていたときも開き直す。レートとチャンネル数は
//! 開くたびに取り直し、[`Recorder::start`] で口述ごとに渡す（以前は起動時の値のままだった）。
//!
//! レビュー C9: 口述ごとの経路には上限を置く（受け手が詰まっても溜め続けない。あふれた分は数えて
//! 停止時にログへ）。録音のコールバックの中ではログを書かない（最初の音声までの時間も停止時に書く）。
use crate::log;
use crate::resample::downmix;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{DeviceId, SampleFormat, Stream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tokio::sync::mpsc::{channel, Receiver, Sender};

/// 口述ごとの経路に溜められる塊の数。コールバックはおよそ 10ms ごとなので約 20 秒ぶん
const QUEUE: usize = 2_000;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum MicMode {
    Always,
    Press,
}

impl MicMode {
    pub fn from_env() -> Self {
        match std::env::var("VOICE_INPUT_MIC").as_deref() {
            Ok("press") => MicMode::Press,
            _ => MicMode::Always,
        }
    }
}

/// 口述 1 回ぶんの音声の行き先と、最初の音声が来た時刻
struct Tap {
    tx: Sender<Vec<f32>>,
    started: Instant,
    /// 押してから最初の音声までの時間（ms）。まだなら None
    first: Option<u128>,
    /// 経路があふれて捨てた塊の数
    dropped: u64,
}

type SharedTap = Arc<Mutex<Option<Tap>>>;

pub struct Recorder {
    mode: MicMode,
    /// 録音中だけ Some。コールバックはここへ送る
    tap: SharedTap,
    stream: Option<Stream>,
    /// 開いているデバイスとそのレート
    device: Option<DeviceId>,
    rate: usize,
    /// ストリームがエラーを知らせた（止まっている）
    broken: Arc<AtomicBool>,
}

impl Recorder {
    /// 起動時に開けなくても失敗にはしない（マイクをあとで挿すこともある）。押したときに開き直す
    pub fn new(mode: MicMode) -> Self {
        let mut r = Recorder {
            mode,
            tap: Arc::new(Mutex::new(None)),
            stream: None,
            device: None,
            rate: 0,
            broken: Arc::new(AtomicBool::new(false)),
        };
        log!("Recorder", "マイクの持ち方: {mode:?}");
        if mode == MicMode::Always {
            if let Err(e) = r.open() {
                log!("Recorder", "起動時にマイクを開けません（押したときに開き直します）: {e}");
            }
        }
        r
    }

    fn open(&mut self) -> Result<(), String> {
        self.stream = None;
        let device = cpal::default_host().default_input_device().ok_or("入力デバイスがありません")?;
        let config = device.default_input_config().map_err(|e| e.to_string())?;
        let rate = config.sample_rate() as usize;
        let channels = config.channels() as usize;
        log!("Recorder", "入力: {}Hz {}ch {:?}", rate, channels, config.sample_format());

        let broken = self.broken.clone();
        let err = move |e: cpal::Error| {
            broken.store(true, Ordering::SeqCst);
            log!("Recorder", "入力のエラー（次に押したときに開き直します）: {e}");
        };
        let stream = match config.sample_format() {
            SampleFormat::F32 => {
                let tap = self.tap.clone();
                device.build_input_stream::<f32, _, _>(
                    config.into(),
                    move |data, _| deliver(&tap, || downmix(data, channels)),
                    err,
                    None,
                )
            }
            SampleFormat::I16 => {
                let tap = self.tap.clone();
                device.build_input_stream::<i16, _, _>(
                    config.into(),
                    move |data, _| {
                        deliver(&tap, || {
                            let f: Vec<f32> = data.iter().map(|&s| s as f32 / i16::MAX as f32).collect();
                            downmix(&f, channels)
                        })
                    },
                    err,
                    None,
                )
            }
            other => return Err(format!("扱えない形式です: {other:?}")),
        }
        .map_err(|e| e.to_string())?;
        stream.play().map_err(|e| e.to_string())?;
        self.stream = Some(stream);
        self.device = device.id().ok();
        self.rate = rate;
        self.broken.store(false, Ordering::SeqCst);
        Ok(())
    }

    /// 開き直すべきか（開いていない・止まった・既定のマイクが変わった）
    fn stale(&self) -> Option<&'static str> {
        if self.stream.is_none() {
            return Some("開いていない");
        }
        if self.broken.load(Ordering::SeqCst) {
            return Some("入力が止まった");
        }
        let now = cpal::default_host().default_input_device().and_then(|d| d.id().ok());
        if now != self.device {
            return Some("既定のマイクが変わった");
        }
        None
    }

    /// 録音を始め、音声を受け取る口とそのレートを返す
    pub fn start(&mut self) -> Result<(Receiver<Vec<f32>>, usize), String> {
        if let Some(why) = self.stale() {
            if self.mode == MicMode::Always || why != "開いていない" {
                log!("Recorder", "マイクを開き直します（{why}）");
            }
            self.open()?;
        }
        let (tx, rx) = channel(QUEUE);
        *lock(&self.tap) = Some(Tap { tx, started: Instant::now(), first: None, dropped: 0 });
        Ok((rx, self.rate))
    }

    /// 録音をやめる。受け取る側には、送り手が消えたことで終わりが伝わる
    pub fn stop(&mut self) {
        if let Some(t) = lock(&self.tap).take() {
            match t.first {
                Some(ms) => log!("Recorder", "押してから最初の音声まで {ms}ms"),
                None => log!("Recorder", "音声が一度も届きませんでした"),
            }
            if t.dropped > 0 {
                log!("Recorder", "受け手が詰まって音声を {} 塊捨てました", t.dropped);
            }
        }
        if self.mode == MicMode::Press {
            self.stream = None;
        }
    }
}

fn lock(tap: &SharedTap) -> std::sync::MutexGuard<'_, Option<Tap>> {
    tap.lock().unwrap_or_else(|e| e.into_inner())
}

/// 録音中なら音声を渡す。録音していないときは変換もしない（待機中の負荷を減らす）。
/// 録音のスレッドなので、待たない・ログを書かない
fn deliver(tap: &SharedTap, make: impl FnOnce() -> Vec<f32>) {
    let mut guard = lock(tap);
    let Some(t) = guard.as_mut() else { return };
    if t.first.is_none() {
        t.first = Some(t.started.elapsed().as_millis());
    }
    if t.tx.try_send(make()).is_err() {
        t.dropped += 1;
    }
}
