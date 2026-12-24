//! 口述の流れの制御（キー → 録音の開始・停止 → 口述ごとのタスク）と、連続口述・異常系（⑥）
//!
//! 口述 1 回ぶんは dictate.rs の [`dictate::run`] のタスクに閉じ込める。Electron 版で、状態を
//! モジュール変数で共有していたために「確定待ち中に次を始めると前のテキストが消える」不具合があった
//! （electron/transcribe.ts の冒頭）。ここでは最初から口述ごとに分ける。
//! 貼り付けの順序は番号札（turns.rs）、HUD の表示は hud_state.rs、貼り付けは paste.rs の担当が守る。
//!
//! 3者レビュー（2026-12-14）で直したこと:
//! - 離したあとの余白（TAIL）を眠って待たない。select! の締め切りにし、その間に押し直されたら
//!   前の口述をすぐ止めて次を始める（A5。以前は 150ms の間キーを受けず、次の頭が前に混ざった）
//! - 短い押下は、取り消しを送ってから録音を止める（A10）
//! - 録音中に Secure Input（パスワード入力）がオンになったら取り消す（A4）
//!
//! 2026-12-15 に Electron 版（electron/hold-to-talk.ts）から移したこと:
//! - 離した直後（ENTER_TAP 以内）の短い押下は Enter キーの要求とみなす。短いか長いか決まるまで
//!   録音を始めない（Enter のたびに接続を 1 つ使わないため）。Return は前の口述の貼り付けの後に送る
//! - トレイ・履歴の窓からの録音の開始／停止（キーが使えないときの道）
//! - 離したあとの余白を、直前の無音の長さで縮める（tail.rs）
//! - キー監視が張れないときはトグル方式（グローバルショートカット）に落ち、張れたら戻る（hotkey.rs）
//!
//! 2 者レビュー（2026-12-15、Fable・Codex）で直したこと:
//! - 「キー監視を張れない」は 5 秒ごとに送り直されるので、同じ理由の 2 回目以降は無視する。録音は止めない
//! - キー監視が戻ったとき、トグルで録音中ならそれが止まるまでショートカットを外さない
//! - 余白の途中のトグルは止めるだけ。トグル・打ち切りでの停止は余白を付けない
//! - キー監視が押されたまま落ちたときの補った離し（Ptt::Lost）は Enter にしない
//! - 待機中の文言は方式（KeyMode）から作り、Secure Input の通知で別の方式の案内に戻さない
//!
//! 環境変数:
//!   VOICE_INPUT_ENTER_TAP_MS  離した直後の短い押下を Enter とみなす窓（既定 400・0 で無効）
//!   VOICE_INPUT_TAIL_MS・VOICE_INPUT_TAIL_ADAPTIVE（tail.rs）、VOICE_INPUT_HOTKEY_MODE・VOICE_INPUT_HOTKEY（hotkey.rs）
use crate::actions::Action;
use crate::dictate::{self, Job};
use crate::gemini_live::Options;
use crate::history::History;
use crate::hud_state::{Board, Mode};
use crate::log;
use crate::paste::{Method, Paster};
use crate::ptt::{self, Ptt};
use crate::recorder::Recorder;
use crate::tail::{self, LoudClock};
use crate::turns::Turns;
use crate::{history_window, hotkey, hud, tray};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Manager};
use tokio::sync::{mpsc::UnboundedReceiver, oneshot};
use tokio::time::sleep_until;

/// これ未満の押下は誤爆として捨てる
const MIN_PRESS: Duration = Duration::from_millis(150);
/// UP を取りこぼしても必ず止める
const MAX_HOLD: Duration = Duration::from_secs(5 * 60);

/// 押している口述
struct Current {
    seq: u64,
    since: Instant,
    cancel: oneshot::Sender<&'static str>,
    /// 最後に声が出ていた時刻（離したときの余白を縮める）
    loud: Arc<LoudClock>,
    /// キーの押しっぱなしで始めたか（false はトグル・トレイ・履歴の窓から）
    by_key: bool,
}

/// 出来事の出どころ
#[derive(Clone, Copy, PartialEq)]
enum Origin {
    /// 押しっぱなしのキー
    Key,
    /// 離した直後の押下を預かっていたが、押し続けたので口述として始める（キー由来）
    KeyHeld,
    /// トグルのショートカット・トレイ・履歴の窓
    Toggle,
    /// 押しっぱなしの上限での打ち切り
    Forced,
}

/// いまのキーの方式。待機中の文言はここから作る（Secure Input の通知で上書きしないため）
enum KeyMode {
    /// キー監視の返事を待っている
    Starting,
    Hold,
    /// トグル方式（文言）
    Toggle(String),
    /// どの方式も使えない（文言。HUD に出し続ける）
    Alert(String),
}

/// 状態の表示先（HUD・トレイ・履歴の窓）にまとめて流す
fn show(app: &AppHandle, text: &str, mode: Mode) {
    hud::apply(app, text, mode);
    tray::status(app, text, mode);
    history_window::status(app, text, mode);
}

fn idle_text() -> String {
    format!("待機中（{}）", ptt::key_name())
}

/// マイクの許可が無い（起動時に確かめる）。許可は起動し直さないと効かないので、出し続ける（レビュー C6）
static MIC_DENIED: AtomicBool = AtomicBool::new(false);

/// 方式と Secure Input から待機中の文言を出す
fn apply_mode(board: &Board, mode: &KeyMode, secure: bool) {
    if MIC_DENIED.load(Ordering::SeqCst) {
        board.set_alert("マイクの許可がありません（システム設定のマイクで VoiceInput をオンにし、起動し直してください）");
        return;
    }
    match mode {
        KeyMode::Starting => {}
        // Secure Input でキーが届かないのは押しっぱなしのときだけ（Electron 版の isSecureInput と同じ）
        KeyMode::Hold if secure => board.set_base("パスワード入力中のためキーが使えません（トレイから録音できます）"),
        KeyMode::Hold => board.set_base(&idle_text()),
        KeyMode::Toggle(text) => board.set_base(text),
        KeyMode::Alert(text) => board.set_alert(text),
    }
}

/// キー監視が使えないので、トグル方式に落とす。登録できなければ手当ての要る状態として出し続ける
fn fall_back(app: &AppHandle, why: &str, alert: &str) -> KeyMode {
    match hotkey::enable(app) {
        Some(accelerator) => KeyMode::Toggle(format!("待機中（{} で開始／停止・{why}）", hotkey::label(&accelerator))),
        None => KeyMode::Alert(alert.to_string()),
    }
}

fn enter_tap_window() -> Duration {
    let ms = std::env::var("VOICE_INPUT_ENTER_TAP_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(400);
    Duration::from_millis(ms)
}

/// キーの出来事を受けて口述を始め・止める。アプリが生きている間ずっと回る
pub async fn controller(app: AppHandle, mut ptt: UnboundedReceiver<Ptt>, mut recorder: Recorder, api_key: String, mic_ok: bool) {
    MIC_DENIED.store(!mic_ok, Ordering::SeqCst);
    let show_app = app.clone();
    let level_app = app.clone();
    let board = Board::new("キー監視を待っています", move |t, m| show(&show_app, t, m), move |v| hud::level(&level_app, v));
    let turns = Turns::new();
    let method = Method::from_env();
    log!("Dictation", "貼り付けの経路: {method:?}");
    let paster = Paster::spawn(method);
    // 履歴の窓から貼り直すときにも使う
    app.manage(paster.clone());
    let history = app.state::<Arc<History>>().inner().clone();
    let opts = Arc::new(Options { api_key, vocabulary: vec![], send_stream_end: false, endpoint: None });
    let secure = Arc::new(AtomicBool::new(false));
    let enter_tap = enter_tap_window();
    let (tail_base, tail_adaptive) = (tail::base(), tail::adaptive());
    log!("Dictation", "離したあとの余白: {}ms（直前の無音で縮める: {tail_adaptive}）", tail_base.as_millis());
    let mut mode = KeyMode::Starting;
    if !mic_ok {
        apply_mode(&board, &mode, false);
    }
    if hotkey::toggle_only() {
        log!("Hotkey", "設定によりトグル方式を使います");
        mode = fall_back(&app, "設定", "ショートカットを登録できません（トレイから録音できます）");
        apply_mode(&board, &mode, false);
    }

    let mut seq = 0u64;
    let mut current: Option<Current> = None;
    // 離したあと、語尾のために録り続けている口述の締め切り
    let mut tail: Option<(u64, Instant)> = None;
    // 最後に本当に離した時刻（誤爆・打ち切り・トグルでの停止を除く）。離した直後の短い押下を見分ける
    let mut last_release: Option<Instant> = None;
    // 離した直後の押下を、Enter か次の口述か決まるまで預かる締め切り
    let mut tap_pending: Option<Instant> = None;
    // 最後に受けた「キー監視を張れない」の理由。ptt-listener は許可が下りるまで 5 秒ごとに送り直すので、
    // 同じ理由の 2 回目以降は無視する（2026-12-15 の 2 者レビュー。以前はそのたびに録音を止めていた）
    let mut degraded: Option<String> = None;
    // キー監視が戻ったが、トグルで始めた録音が続いているのでショートカットを外すのを待っている
    let mut disable_pending = false;

    loop {
        if disable_pending && current.is_none() {
            disable_pending = false;
            hotkey::disable(&app);
        }
        let hold_deadline = current.as_ref().map(|c| c.since + MAX_HOLD);
        let (ev, origin) = tokio::select! {
            ev = ptt.recv() => match ev {
                Some(Ptt::Toggle) => {
                    if current.is_none() {
                        if let Some((prev, _)) = tail.take() {
                            // 余白の途中で「停止」が来た。止めるだけにする（Electron 版の toggleRecording と同じ。
                            // 以前は新しい口述を始めていた）
                            log!("Dictation", "[{prev}] 余白の途中で停止が来たので止めます");
                            recorder.stop();
                            board.recording(None);
                            continue;
                        }
                    }
                    (if current.is_some() { Ptt::Up } else { Ptt::Down }, Origin::Toggle)
                }
                Some(ev) => (ev, Origin::Key),
                None => return,
            },
            _ = async { sleep_until(hold_deadline.unwrap().into()).await }, if hold_deadline.is_some() => {
                log!("Dictation", "押しっぱなしの上限（{} 秒）で止めます", MAX_HOLD.as_secs());
                (Ptt::Up, Origin::Forced)
            }
            _ = async { sleep_until(tail.unwrap().1.into()).await }, if tail.is_some() => {
                tail = None;
                recorder.stop();
                board.recording(None);
                continue;
            }
            _ = async { sleep_until(tap_pending.unwrap().into()).await }, if tap_pending.is_some() => {
                // 押し続けているので、Enter ではなく次の口述として始める
                tap_pending = None;
                log!("Dictation", "押し続けているので口述として始めます");
                (Ptt::Down, Origin::KeyHeld)
            }
        };
        match ev {
            Ptt::Down => {
                if current.is_some() || tap_pending.is_some() {
                    continue; // 自動リピートの二重防御
                }
                // 離した直後の押下は Enter の要求かもしれない。短いか長いか決まるまで録音を始めない
                let recent = last_release.is_some_and(|t| t.elapsed() <= enter_tap);
                if origin == Origin::Key && tail.is_none() && !enter_tap.is_zero() && recent {
                    tap_pending = Some(Instant::now() + MIN_PRESS);
                    continue;
                }
                if let Some((prev, _)) = tail.take() {
                    // 余白の途中で押し直した。前の口述の録音はここで止める
                    log!("Dictation", "[{prev}] 押し直されたので、余白を待たずに止めます");
                    recorder.stop();
                }
                let (audio, rate) = match recorder.start() {
                    Ok(v) => v,
                    Err(e) => {
                        log!("Dictation", "録音を始められません: {e}");
                        board.recording(None);
                        board.notice("録音を始められません（マイクを確かめてください）");
                        continue;
                    }
                };
                seq += 1;
                let (cancel, cancel_rx) = oneshot::channel();
                let loud = Arc::new(LoudClock::default());
                let by_key = matches!(origin, Origin::Key | Origin::KeyHeld);
                current = Some(Current { seq, since: Instant::now(), cancel, loud: loud.clone(), by_key });
                board.set(seq, "録音中…");
                board.recording(Some(seq));
                let job = Job {
                    seq,
                    audio,
                    rate,
                    cancel: cancel_rx,
                    opts: opts.clone(),
                    ticket: turns.ticket(seq),
                    board: board.clone(),
                    paster: paster.clone(),
                    target: dictate::target_now(),
                    secure: secure.clone(),
                    history: history.clone(),
                    loud,
                };
                tokio::spawn(dictate::run(job));
            }
            Ptt::Up => {
                if origin == Origin::Key && tap_pending.take().is_some() {
                    // 離した直後の短い押下。録音は始めていないので、Enter を送るだけにする。
                    // 続けてつつけば Enter を続けて送れるよう、起点を今にずらす
                    last_release = Some(Instant::now());
                    seq += 1;
                    log!("Dictation", "[{seq}] 離した直後の短い押下: Return キーを送ります");
                    let ticket = turns.ticket(seq);
                    let (paster, board, secure, target) = (paster.clone(), board.clone(), secure.clone(), dictate::target_now());
                    tokio::spawn(async move {
                        // 前の口述の貼り付けが済んでから送る。札は ticket の Drop で次へ回る
                        ticket.wait().await;
                        if secure.load(Ordering::SeqCst) {
                            return;
                        }
                        if let Err(e) = paster.run(vec![Action::Return], target).await {
                            log!("Dictation", "[{seq}] {e}");
                            board.notice(&e);
                        }
                    });
                    continue;
                }
                let Some(c) = current.take() else { continue };
                let forced = origin == Origin::Forced;
                if !forced && c.since.elapsed() < MIN_PRESS {
                    log!("Dictation", "[{}] 短い押下なので捨てます（{}ms）", c.seq, c.since.elapsed().as_millis());
                    // 取り消しを先に送り、それから止める（A10）
                    let _ = c.cancel.send("短い押下");
                    recorder.stop();
                    board.recording(None);
                    continue;
                }
                // 送り手を手放す（取り消しではない）
                drop(c.cancel);
                // 打ち切りとトグルでの停止は余白を付けない（Electron 版の toggleRecording と同じ）
                if origin != Origin::Key {
                    recorder.stop();
                    board.recording(None);
                    continue;
                }
                // ここから先はキーを本当に離した。次の押下が Enter かを測る起点にする
                last_release = Some(Instant::now());
                // 語尾のため余白だけ録り続けてから止める。言い終わって黙っていたぶんは差し引く
                let wait = if tail_adaptive {
                    let quiet_for = c.loud.quiet_for();
                    let wait = tail::plan(tail_base, quiet_for, c.since.elapsed());
                    let quiet = quiet_for.map_or("確かめられず".to_string(), |q| format!("{}ms", q.as_millis()));
                    log!("Dictation", "[{}] 離したあとの余白 {}ms（直前の無音 {quiet}）", c.seq, wait.as_millis());
                    wait
                } else {
                    tail_base
                };
                if wait.is_zero() {
                    recorder.stop();
                    board.recording(None);
                } else {
                    tail = Some((c.seq, Instant::now() + wait));
                }
            }
            Ptt::Lost => {
                // キー監視が押されたまま落ちた。本物の離しではないので、Enter にも次の押下の起点にもしない
                log!("PTT", "キー監視が押されたまま止まったので、離したことにします");
                if tap_pending.take().is_some() {
                    log!("Dictation", "預かっていた短い押下は Enter にしません");
                }
                if current.as_ref().is_some_and(|c| c.by_key) {
                    let c = current.take().unwrap();
                    log!("Dictation", "[{}] キー監視が止まったので、ここまでで止めます", c.seq);
                    drop(c.cancel);
                    recorder.stop();
                    board.recording(None);
                }
            }
            Ptt::Toggle => unreachable!("受けたところで Down・Up に読み替えた"),
            Ptt::Secure(on) => {
                log!("PTT", "Secure Input: {on}");
                secure.store(on, Ordering::SeqCst);
                if on {
                    if let Some(c) = current.take() {
                        log!("Dictation", "[{}] パスワード入力中になったので取り消します", c.seq);
                        let _ = c.cancel.send("Secure Input");
                        recorder.stop();
                        board.recording(None);
                        board.notice("パスワード入力中なので取り消しました");
                    }
                }
                apply_mode(&board, &mode, on);
            }
            Ptt::Ready => {
                log!("PTT", "キー監視を張りました");
                degraded = None;
                // 押しっぱなしが使えるようになった。トグルは外す（両方効くと状態がずれる）。
                // ただしトグルで始めた録音の途中なら、その停止の手段を残すため、止まるまで待つ
                if current.as_ref().is_some_and(|c| !c.by_key) && hotkey::registered() {
                    log!("Hotkey", "トグルで録音中なので、止まってからショートカットを外します");
                    disable_pending = true;
                } else {
                    hotkey::disable(&app);
                }
                mode = KeyMode::Hold;
                apply_mode(&board, &mode, secure.load(Ordering::SeqCst));
            }
            Ptt::Degraded(why) => {
                if degraded.as_deref() == Some(why.as_str()) {
                    continue; // 5 秒ごとの送り直し
                }
                log!("PTT", "キー監視を張れません: {why}");
                degraded = Some(why.clone());
                disable_pending = false;
                // タップが張れていないので、このキー監視から DOWN は来ていない。録音は止めない
                // （押したまま落ちた場合は Ptt::Lost が離しを補う）
                let (short, alert) = if why == "accessibility" {
                    ("アクセシビリティ未許可".to_string(), "アクセシビリティの許可を待っています".to_string())
                } else {
                    (format!("キー監視なし: {why}"), format!("キー監視を張れません（{why}）"))
                };
                mode = fall_back(&app, &short, &alert);
                apply_mode(&board, &mode, false);
            }
            Ptt::GaveUp => {
                log!("PTT", "キー監視の作り直しを諦めました");
                disable_pending = false;
                if current.as_ref().is_some_and(|c| c.by_key) {
                    drop(current.take());
                    recorder.stop();
                    board.recording(None);
                }
                mode = fall_back(&app, "キー監視が停止", "キー監視が止まりました（アプリを起動し直してください）");
                apply_mode(&board, &mode, false);
            }
        }
    }
}
