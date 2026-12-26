//! 口述 1 回ぶん（録音を流す → 確定を受ける → 番を待って貼る）
//!
//! 気をつけていること:
//! - 録音中も受信を select! の腕で受ける。切断に気づかず話し続けない、確定を読み捨てない
//! - 捨てる経路では接続を止め、セッションを閉じる（接続待ちのタスクは [`AbortOnDrop`]）
//! - 無音・短すぎるの判定は、接続を待つ前に行う。停止時の端数も音量の判定に入れる
//! - 取り消しと「音声の終わり」が同時に来たら取り消しを優先する
//! - 番号札と HUD は Drop で必ず片付ける
use crate::actions::{self, Action};
use crate::clipboard;
use crate::history::History;
use crate::gemini_live::{self, Event, Options, Session, BYTES_PER_SECOND};
use crate::hud_state::Board;
use crate::log;
use crate::paste::Paster;
use crate::resample::{rms, To16k};
use crate::tail::LoudClock;
use crate::turns::Ticket;
use crate::verbatim::tidy;
use crate::{replacements, silence_watch, vocabulary};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc::Receiver, oneshot};
use tokio::task::JoinHandle;

/// 接続待ちのまま離されたとき、保留音声を送り切るために待つ上限
const CONNECT_WAIT_ON_STOP: Duration = Duration::from_millis(1_500);
/// 保留できる音声（100ms 単位）の上限。約 30 秒
const MAX_PENDING: usize = 300;
/// これ未満の音声しか無ければ語は返らない
const MIN_SPEECH_SECONDS: f64 = 0.3;
/// 100ms のうち一度もこれを超えなければ無音（マイクの許可が無いときのデジタルの無音を貼らない）。
/// MacBook の内蔵マイクでは口述 5 回の最大 rms が 0.0102〜0.0348 で、最も低い回は 0.01 すれすれ
/// だったので、0.01 では小声を捨てうる（2026-12-14）。
/// 部屋の雑音は越えてよい（文字が届かなければ短い猶予で閉じる: gemini_live の NO_SPEECH_GRACE）
const SILENCE_RMS: f32 = 0.001;
/// 100ms ぶんの 16kHz サンプル数
const CHUNK_SAMPLES: usize = BYTES_PER_SECOND / 2 / 10;

/// 口述 1 回に要るもの。制御側（dictation.rs）が押したときに作る
pub struct Job {
    pub seq: u64,
    pub audio: Receiver<Vec<f32>>,
    pub rate: usize,
    /// 取り消し（理由）。送り手が普通に手放されたら取り消しではない
    pub cancel: oneshot::Receiver<&'static str>,
    pub opts: Arc<Options>,
    pub ticket: Ticket,
    pub board: Arc<Board>,
    pub paster: Paster,
    /// 押したときの前面アプリ
    pub target: Option<i32>,
    /// Secure Input（パスワード入力中）か
    pub secure: Arc<AtomicBool>,
    pub history: Arc<History>,
    /// 最後に声が出ていた時刻。離したときの余白を縮めるのに制御側が読む（tail.rs）
    pub loud: Arc<LoudClock>,
}

/// 口述が終わったら（失敗・panic でも）HUD から外す
struct HudGuard {
    board: Arc<Board>,
    seq: u64,
}

impl Drop for HudGuard {
    fn drop(&mut self) {
        self.board.done(self.seq, None);
    }
}

/// 落とすと止まるタスク
struct AbortOnDrop<T>(JoinHandle<T>);

impl<T> Drop for AbortOnDrop<T> {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub async fn run(job: Job) {
    let Job { seq, mut audio, rate, mut cancel, opts, ticket, board, paster, target, secure, history, loud } = job;
    let _hud = HudGuard { board: board.clone(), seq };
    // 辞書は口述のたびに読み直す（Electron 版と同じ。ファイルを直せば次の口述から効く）
    let vocab = vocabulary::load();
    if !vocab.phrases.is_empty() {
        log!("Vocabulary", "[{seq}] {} 語を読み込みました（置き換え {} 項目）", vocab.phrases.len(), vocab.replacements.len());
    }
    let opts = Arc::new(Options { vocabulary: vocab.phrases.clone(), ..(*opts).clone() });
    let result = dictate(&board, seq, &mut audio, rate, &mut cancel, opts, &loud).await;
    // VERBATIM が語の間に入れる空白と疑問符を整え、「エンター」だけの文を独立した行にしてから、
    // 文の中で別表記に化けた辞書の語を戻す（置き換えは空白を詰めてからでないと当たらない）。
    // ログには件数だけを出す
    let polish = |text: &str| {
        let (text, count) = replacements::apply(&actions::tidy_verbatim(text), &vocab.replacements, &vocab.phrases);
        if count > 0 {
            log!("Dictation", "[{seq}] 辞書の置き換え: {count} か所");
        }
        text
    };
    drop(audio);
    // 自分の番が来るまで待ち、貼るか飛ばすかする。札は ticket の Drop で次へ回る
    ticket.wait().await;
    match result {
        Ok(Some((text, stopped))) => {
            let list = actions::to_actions(&polish(&text));
            deliver(Delivery { seq, list, stopped, board: &board, history: &history, paster: &paster, target, secure: &secure, notice: None })
                .await;
        }
        Ok(None) => board.done(seq, None),
        Err(Failure { message, fallback: Some((interim, stopped)), .. }) => {
            // 確定が上限に間に合わなかった。仮結果は録音の先頭からの累積なので、それを貼る
            // （Electron 版と同じ）
            log!("Dictation", "[{seq}] {message}。最後の仮結果を貼ります");
            // 末尾が欠けていたり、確定で変わったりしうるので、「エンター」の Return は送らない
            // （途中の文のままチャットが送信されるのを防ぐ）
            let (list, held) = actions::without_return(actions::to_actions(&polish(&interim)));
            let notice = Some(match (held, list.is_empty()) {
                (false, _) => "確定が間に合わず、途中の聞き取りを貼りました",
                (true, false) => "確定が間に合わず、途中の聞き取りを貼りました（Return は送っていません）",
                (true, true) => "確定が間に合わなかったので、Return を送りませんでした",
            });
            deliver(Delivery { seq, list, stopped, board: &board, history: &history, paster: &paster, target, secure: &secure, notice })
                .await;
        }
        Err(Failure { message, partial, .. }) => {
            log!("Dictation", "[{seq}] {message}");
            // 途中まで届いた文は貼らない（完全な文に見えてしまう）が、履歴には控える
            let partial = partial.map(|p| text_of(&actions::to_actions(&polish(&p)))).filter(|p| !p.trim().is_empty());
            match partial {
                Some(p) => {
                    history.add(&p);
                    board.done(seq, Some("文字起こしが途中で切れました（途中までを履歴に控えました）"));
                }
                None => board.done(seq, Some("文字起こしに失敗しました")),
            }
        }
    }
}

/// 貼るものと、その行き先
struct Delivery<'a> {
    seq: u64,
    list: Vec<Action>,
    stopped: Instant,
    board: &'a Arc<Board>,
    history: &'a History,
    paster: &'a Paster,
    target: Option<i32>,
    secure: &'a AtomicBool,
    /// 貼れたとき（貼るものが無かったときも）に添える知らせ
    notice: Option<&'static str>,
}

/// 履歴に控えてから貼る
async fn deliver(d: Delivery<'_>) {
    let Delivery { seq, list, stopped, board, history, paster, target, secure, notice } = d;
    if list.is_empty() {
        board.done(seq, notice);
        return;
    }
    // 貼る前に控える（貼り付けに失敗しても口述が消えないように）。控えるのは貼る文字だけで、
    // 履歴から貼り直したときにチャットが送信されないよう Return は含めない
    let body = text_of(&list);
    history.add(&body);
    if secure.load(Ordering::SeqCst) {
        log!("Dictation", "[{seq}] パスワード入力中なので貼りません（{}）", log::chars(&body));
        board.done(seq, Some("パスワード入力中なので貼りませんでした（履歴に控えました）"));
        return;
    }
    board.set(seq, "貼り付け中…");
    let returns = list.iter().filter(|a| **a == Action::Return).count();
    match paster.run(list, target).await {
        Ok(()) => {
            let keys = if returns > 0 { format!("＋Return {returns} 回") } else { String::new() };
            log!("Dictation", "[{seq}] 貼り付けました（停止から {}ms・{}）{keys}", stopped.elapsed().as_millis(), log::chars(&body));
            board.done(seq, notice);
        }
        Err(e) => {
            log!("Dictation", "[{seq}] {e}");
            board.done(seq, Some(&e));
        }
    }
}

/// 列の中の貼る文字だけ（Return は除く）
fn text_of(list: &[Action]) -> String {
    list.iter()
        .filter_map(|a| match a {
            Action::Text(t) => Some(t.as_str()),
            Action::Return => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 口述の失敗。確定の一部が届いていれば partial に持つ。
/// 確定が上限に間に合わず仮結果があれば、fallback に（仮結果, 録音を止めた時刻）を持つ
struct Failure {
    message: String,
    partial: Option<String>,
    fallback: Option<(String, Instant)>,
}

impl From<String> for Failure {
    fn from(message: String) -> Self {
        Failure { message, partial: None, fallback: None }
    }
}

impl From<&str> for Failure {
    fn from(message: &str) -> Self {
        message.to_string().into()
    }
}

/// 音量の記録（100ms ごと）
#[derive(Default)]
struct Level {
    seconds: f64,
    peak: f32,
}

impl Level {
    fn add(&mut self, samples: &[i16]) {
        if samples.is_empty() {
            return;
        }
        self.seconds += samples.len() as f64 / 16_000.0;
        self.peak = self.peak.max(rms(samples));
    }
    fn loud(&self) -> bool {
        self.peak > SILENCE_RMS
    }
}

fn to_bytes(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|s| s.to_le_bytes()).collect()
}

/// 録音を流し、確定テキストと「録音を止めた時刻」を返す。捨てるときは Ok(None)
async fn dictate(
    board: &Arc<Board>,
    seq: u64,
    audio: &mut Receiver<Vec<f32>>,
    rate: usize,
    cancel: &mut oneshot::Receiver<&'static str>,
    opts: Arc<Options>,
    loud: &LoudClock,
) -> Result<Option<(String, Instant)>, Failure> {
    let mut connecting = AbortOnDrop(tokio::spawn(async move { gemini_live::connect(&opts).await }));
    let mut session: Option<Session> = None;
    let mut resampler = To16k::new(rate);
    let mut buf: Vec<i16> = Vec::new();
    let mut pending: VecDeque<Vec<u8>> = VecDeque::new();
    let mut level = Level::default();
    let mut cancel_released = false;

    // 録音中: 音声を 100ms ずつ送る。接続前の音声は保留する
    let ended: Result<Instant, &'static str> = loop {
        tokio::select! {
            res = &mut *cancel, if !cancel_released => match res {
                Ok(reason) => break Err(reason),
                // 普通に離したとき制御側は送り手を手放す。それは取り消しではない
                Err(_) => cancel_released = true,
            },
            res = &mut connecting.0, if session.is_none() => {
                let mut s = res.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
                s.activity_start().await.map_err(|e| e.to_string())?;
                while let Some(chunk) = pending.pop_front() {
                    s.send_audio(&chunk).await.map_err(|e| e.to_string())?;
                }
                session = Some(s);
            }
            ev = async { session.as_mut().unwrap().next_event().await }, if session.is_some() => match ev {
                Event::Interim(t) => board.set(seq, &tidy(&t)),
                Event::Closed(reason) => return Err(format!("録音中に接続が閉じられました: {reason}").into()),
                Event::Final(_) | Event::GenerationComplete => {} // Session が貯めている
            },
            chunk = audio.recv() => match chunk {
                Some(mono) => {
                    resampler.push(&mono, &mut buf);
                    while buf.len() >= CHUNK_SAMPLES {
                        let piece: Vec<i16> = buf.drain(..CHUNK_SAMPLES).collect();
                        level.add(&piece);
                        let r = rms(&piece);
                        loud.observe(r);
                        board.level(seq, r);
                        let bytes = to_bytes(&piece);
                        match session.as_mut() {
                            Some(s) => s.send_audio(&bytes).await.map_err(|e| e.to_string())?,
                            None if pending.len() < MAX_PENDING => pending.push_back(bytes),
                            None => return Err("接続を待つ間の音声が上限（約 30 秒）を超えました".into()),
                        }
                    }
                }
                None => break Ok(Instant::now()),
            }
        }
    };

    // 取り消しと音声の終わりが同時なら、取り消しを優先する
    let ended = match (ended, cancel.try_recv()) {
        (Err(reason), _) | (Ok(_), Ok(reason)) => Err(reason),
        (Ok(t), Err(_)) => Ok(t),
    };
    let stopped = match ended {
        Ok(t) => t,
        Err(reason) => {
            log!("Dictation", "[{seq}] 取り消しました（{reason}）");
            if let Some(s) = session {
                s.close().await;
            }
            return Ok(None);
        }
    };

    // 停止: 端数とリサンプラの残りを吐き出す。端数も音量の判定に入れる
    resampler.finish(&mut buf);
    level.add(&buf);
    if !buf.is_empty() {
        pending.push_back(to_bytes(&buf));
    }

    // 捨てるものは、接続を待たずにここで捨てる
    let discard = if level.seconds < MIN_SPEECH_SECONDS {
        Some(format!("音声が短すぎるので捨てます（{:.2} 秒）", level.seconds))
    } else if !level.loud() {
        // 続いたらマイク本体のミュートを疑って知らせる（HUD は口述が終わると知らせを出す）
        if let Some(n) = silence_watch::silent() {
            log!("Dictation", "[{seq}] 無音が {n} 回続いたので HUD で知らせます");
            board.notice(silence_watch::MESSAGE);
        }
        Some(format!("無音でした（最大 rms {:.4}、音声 {:.1} 秒。マイクの許可が無いと無音になります）", level.peak, level.seconds))
    } else {
        silence_watch::heard();
        None
    };
    if let Some(why) = discard {
        log!("Dictation", "[{seq}] {why}");
        if let Some(s) = session {
            s.close().await;
        }
        return Ok(None);
    }

    let mut s = match session {
        Some(s) => s,
        None => {
            // 接続前に離された。少しだけ待って、保留音声を送り切る（間に合わなければ接続も止める）
            let res = tokio::time::timeout(CONNECT_WAIT_ON_STOP, &mut connecting.0)
                .await
                .map_err(|_| "接続が間に合わないまま止まったので捨てます".to_string())?;
            let mut s = res.map_err(|e| e.to_string())?.map_err(|e| e.to_string())?;
            s.activity_start().await.map_err(|e| e.to_string())?;
            s
        }
    };
    while let Some(chunk) = pending.pop_front() {
        s.send_audio(&chunk).await.map_err(|e| e.to_string())?;
    }
    board.set(seq, "確定待ち…");
    let done = s.finish(|t| board.set(seq, &tidy(t))).await.map_err(|e| {
        let message = e.to_string();
        match e {
            gemini_live::Error::FlushTimeout { partial, interim } => {
                let fallback = (!interim.trim().is_empty()).then_some((interim, stopped));
                Failure { message, partial: Some(partial), fallback }
            }
            gemini_live::Error::Incomplete { partial, .. } => Failure { message, partial: Some(partial), fallback: None },
            _ => message.into(),
        }
    })?;
    if !done.heard {
        log!(
            "Dictation",
            "[{seq}] 文字が届かなかったので、話していないとみなして閉じました（{}・{}ms、音声 {:.1} 秒、最大 rms {:.4}）",
            if done.complete { "generationComplete が届いた" } else { "猶予切れ" },
            done.flush.as_millis(),
            level.seconds,
            level.peak
        );
        return Ok(None);
    }
    log!(
        "Dictation",
        "[{seq}] 確定 {}ms（{} 通、音声 {:.1} 秒、最大 rms {:.4}）",
        done.flush.as_millis(),
        done.pieces,
        level.seconds,
        level.peak
    );
    if done.text.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some((done.text, stopped)))
}

/// 押したときの前面アプリ（貼る直前に照合する）
pub fn target_now() -> Option<i32> {
    clipboard::frontmost_pid()
}
