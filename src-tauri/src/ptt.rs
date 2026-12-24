//! 押しっぱなしのキー監視（native/ptt-listener を sidecar として起動する）
//!
//! ヘルパの出力は 1 行 1 つ: READY / DOWN / UP / DEGRADED <理由> / SECURE on|off。
//! 落ちたときに「押されたまま」で終わらせないのがここの責任（electron/ptt-helper.ts と同じ）。
//! 録音中に死んだら UP を補ってから作り直す。
use crate::log;
use std::io::{BufRead, BufReader};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// 既定は F9（kVK_F9 = 0x65）。Electron 版の F8 と取り合わないようにした。
/// 環境変数 VOICE_INPUT_PTT_KEYCODE で替えられる（Electron 版と同じ名前。100 = F8）
const DEFAULT_KEY_CODE: u32 = 101;

/// 見るキーコード
pub fn key_code() -> u32 {
    std::env::var("VOICE_INPUT_PTT_KEYCODE").ok().and_then(|v| v.parse().ok()).unwrap_or(DEFAULT_KEY_CODE)
}

/// 表示用のキーの名前（electron/hotkey.ts の KEY_NAMES と同じ）。無ければ番号のまま
pub fn key_name() -> String {
    let code = key_code();
    let name = match code {
        96 => "F5",
        97 => "F6",
        98 => "F7",
        100 => "F8",
        101 => "F9",
        109 => "F10",
        103 => "F11",
        111 => "F12",
        99 => "F3",
        118 => "F4",
        _ => return format!("キー {code}"),
    };
    name.to_string()
}
const RESTART_DELAY: Duration = Duration::from_secs(1);
const MAX_RESTARTS: u32 = 3;
/// これだけ生きていたら安定とみなし、失敗の数を戻す
const STABLE: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, PartialEq)]
pub enum Ptt {
    Ready,
    Down,
    Up,
    Degraded(String),
    Secure(bool),
    /// 作り直しを諦めた
    GaveUp,
    /// トレイ・履歴の窓からの録音の開始／停止（キーが使えないときの道）
    Toggle,
    /// キー監視が押されたまま落ちたので補った離し。本物の UP と違い、Enter の要求にも
    /// 次の押下の起点にもしない（2026-12-15 レビュー）
    Lost,
}

/// 動いている補助の pid（無ければ 0）。アプリの終了時に止めるため（レビュー C8）
static CHILD_PID: AtomicI32 = AtomicI32::new(0);
/// 終了に向かっている。補助を作り直さない
static STOPPING: AtomicBool = AtomicBool::new(false);

/// アプリの終了時に呼ぶ。補助を止め、作り直さない（止めないと、親が消えたあとも
/// キーを握ったまま次の書き込みまで残る）
pub fn stop() {
    STOPPING.store(true, Ordering::SeqCst);
    let pid = CHILD_PID.swap(0, Ordering::SeqCst);
    if pid > 0 {
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
}

pub fn spawn(tx: UnboundedSender<Ptt>) {
    std::thread::spawn(move || {
        let exe = std::env::current_exe().expect("実行ファイルの場所");
        let helper = exe.with_file_name("ptt-listener");
        let mut failures = 0;
        loop {
            let started = Instant::now();
            let code = key_code();
            log!("PTT", "キー監視を起動します: keycode={code}（消費する）");
            let child = Command::new(&helper)
                .args(["--keycode", &code.to_string(), "--consume"])
                .env_remove("GEMINI_API_KEY") // キーを子に継がせない（レビュー C2）
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn();
            let mut child = match child {
                Ok(c) => c,
                Err(e) => {
                    log!("PTT", "起動できません: {e}");
                    let _ = tx.send(Ptt::GaveUp);
                    return;
                }
            };
            CHILD_PID.store(child.id() as i32, Ordering::SeqCst);
            if STOPPING.load(Ordering::SeqCst) {
                let _ = child.kill();
            }
            let mut held = false;
            if let Some(out) = child.stdout.take() {
                for line in BufReader::new(out).lines().map_while(Result::ok) {
                    let ev = match line.split_once(' ').map_or((line.as_str(), ""), |(a, b)| (a, b)) {
                        ("READY", _) => Ptt::Ready,
                        ("DOWN", _) => { held = true; Ptt::Down }
                        ("UP", _) => { held = false; Ptt::Up }
                        ("DEGRADED", why) => Ptt::Degraded(why.to_string()),
                        ("SECURE", v) => Ptt::Secure(v == "on"),
                        _ => continue,
                    };
                    if tx.send(ev).is_err() {
                        let _ = child.kill();
                        return;
                    }
                }
            }
            let status = child.wait();
            CHILD_PID.store(0, Ordering::SeqCst);
            log!("PTT", "キー監視が終了しました: {status:?}");
            if STOPPING.load(Ordering::SeqCst) {
                return;
            }
            if held {
                // UP が永久に来なくなるので補う
                let _ = tx.send(Ptt::Lost);
            }
            if started.elapsed() >= STABLE {
                failures = 0;
            }
            failures += 1;
            if failures > MAX_RESTARTS {
                let _ = tx.send(Ptt::GaveUp);
                return;
            }
            std::thread::sleep(RESTART_DELAY);
        }
    });
}
