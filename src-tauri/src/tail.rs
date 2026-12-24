//! 離したあとの余白（TAIL）を、直前の無音の長さで縮める（electron/hold-to-talk.ts の tailFor を写したもの）
//!
//! 余白が要るのは「言い終わる前に指が動いた」ときだけ。言い終わって一呼吸してから離したなら、
//! 待っても無音が増えるだけで遅くなる。そこで、声が出ていない時間を余白から差し引く。
//!
//! Electron 版との違い:
//! - 「声が出ている」の線を固定の rms 0.01 にしない。MacBook の内蔵マイクでは、話し声の
//!   最大 rms が 0.0029（小声の「はい」）〜0.0436、黙って押したときの部屋の音が 0.0023〜0.0136 で
//!   重なっていた（2026-12-14〜15 のログ）。そこで、その口述の最近の最大の [`RELATIVE`] 倍を線にする。
//!   線は [`FLOOR`] 以上・[`CEILING`]（Electron 版の線）以下に収め、Electron 版より厳しくしない
//! - 最大は 100ms ごとに [`DECAY`] 倍ずつ下げる。最初の咳・クリックが線を上げたままにして、
//!   後の小声を無音とみなさないため（2026-12-15 の 2 者レビュー）
//! - 差し引くのは「届いた音で確かめた無音」だけ。最後に届いた 100ms より後（まだ届いていない音）は
//!   無音に数えない。届くのが遅れている（[`STALE`] より前）なら縮めない（同レビュー）
//! - 余白は [`MIN_TAIL`] 残す。届いていない最後の数十 ms に言い始めた語の頭を切らないため
//! - 録音の合計が [`MIN_RECORDING`] に届くまでは縮めない。短い押下で余白を縮めると、口述が
//!   0.3 秒未満になって丸ごと捨てられる（dictate.rs の MIN_SPEECH_SECONDS。同レビュー）
//!
//! 環境変数（Electron 版と同じ名前）:
//!   VOICE_INPUT_TAIL_MS        離してから止めるまでの余白（既定 150）
//!   VOICE_INPUT_TAIL_ADAPTIVE  0 で差し引きをやめ、VOICE_INPUT_TAIL_MS をそのまま使う
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// その口述の最近の最大音量に対する割合。これ以上なら声が出ているとみなす
const RELATIVE: f32 = 0.3;
/// 声とみなす線の下限（デジタルの無音・ごく小さな雑音を声にしない）
const FLOOR: f32 = 0.002;
/// 声とみなす線の上限（Electron 版の固定の線）
const CEILING: f32 = 0.01;
/// 100ms ごとに最大を下げる割合（約 300ms で半分）
const DECAY: f32 = 0.8;
/// 縮めても残す余白
const MIN_TAIL: Duration = Duration::from_millis(50);
/// 最後に届いた 100ms がこれより前なら、届くのが遅れているとみなして縮めない
const STALE: Duration = Duration::from_millis(200);
/// 押してから止めるまでの合計がこれに届くまでは縮めない（0.3 秒＋余裕）
const MIN_RECORDING: Duration = Duration::from_millis(350);

/// 余白の満額
pub fn base() -> Duration {
    let ms = std::env::var("VOICE_INPUT_TAIL_MS").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(150);
    Duration::from_millis(ms)
}

/// 直前の無音で差し引くか
pub fn adaptive() -> bool {
    std::env::var("VOICE_INPUT_TAIL_ADAPTIVE").map_or(true, |v| v.trim() != "0")
}

/// 離したときに待つ長さ。quiet は確かめた無音（無ければ満額）、held は押していた長さ
pub fn plan(base: Duration, quiet: Option<Duration>, held: Duration) -> Duration {
    let Some(quiet) = quiet else { return base };
    let shrunk = base.saturating_sub(quiet).max(MIN_TAIL.min(base));
    // 短い口述を丸ごと捨てさせない（満額までに限る）
    let needed = MIN_RECORDING.saturating_sub(held).min(base);
    shrunk.max(needed)
}

#[derive(Default)]
struct State {
    /// 最近の最大（100ms ごとに DECAY 倍ずつ下がる）
    peak: f32,
    last_loud: Option<Instant>,
    /// 最後に 100ms を受け取った時刻
    last_seen: Option<Instant>,
}

/// 口述 1 回ぶんの「最後に声が出ていた時刻」。録音側（dictate.rs）が 100ms ごとに書き、制御側が離したときに読む
#[derive(Default)]
pub struct LoudClock(Mutex<State>);

impl LoudClock {
    /// 100ms ぶんの音量を記録する
    pub fn observe(&self, rms: f32) {
        self.observe_at(rms, Instant::now());
    }

    fn observe_at(&self, rms: f32, now: Instant) {
        let mut s = self.0.lock().unwrap();
        s.peak = rms.max(s.peak * DECAY);
        if rms >= (s.peak * RELATIVE).clamp(FLOOR, CEILING) {
            s.last_loud = Some(now);
        }
        s.last_seen = Some(now);
    }

    /// 届いた音で確かめた無音の長さ。声がまだ出ていない・届くのが遅れているなら None（縮めない）
    pub fn quiet_for(&self) -> Option<Duration> {
        self.quiet_at(Instant::now())
    }

    fn quiet_at(&self, now: Instant) -> Option<Duration> {
        let s = self.0.lock().unwrap();
        let (loud, seen) = (s.last_loud?, s.last_seen?);
        if now.saturating_duration_since(seen) > STALE {
            return None;
        }
        Some(seen.saturating_duration_since(loud))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: fn(u64) -> Duration = Duration::from_millis;

    /// t0 から 100ms おきに音量を入れる
    fn feed(levels: &[f32]) -> (LoudClock, Instant) {
        let clock = LoudClock::default();
        let t0 = Instant::now();
        for (i, &v) in levels.iter().enumerate() {
            clock.observe_at(v, t0 + MS(100 * i as u64));
        }
        (clock, t0)
    }

    #[test]
    fn 確かめた無音のぶん余白を縮める() {
        assert_eq!(plan(MS(150), Some(MS(40)), MS(2000)), MS(110));
        // 縮めても 50ms は残す
        assert_eq!(plan(MS(150), Some(MS(400)), MS(2000)), MS(50));
        assert_eq!(plan(MS(150), None, MS(2000)), MS(150));
        // 余白を 0 にした設定はそのまま
        assert_eq!(plan(MS(0), Some(MS(10)), MS(2000)), MS(0));
    }

    #[test]
    fn 短い口述は合計が足りるまで縮めない() {
        // 180ms で離した。縮めると 230ms になり 0.3 秒未満で捨てられる
        assert_eq!(plan(MS(150), Some(MS(80)), MS(180)), MS(150));
        assert_eq!(plan(MS(150), Some(MS(300)), MS(260)), MS(90));
    }

    #[test]
    fn 最大音量に比べて小さい音は無音とみなす() {
        let (clock, t0) = feed(&[0.03, 0.02, 0.005, 0.004]);
        assert_eq!(clock.quiet_at(t0 + MS(300)), Some(MS(200)));
    }

    #[test]
    fn 最初の大きな雑音のあとの小声も声とみなす() {
        // 2026-12-15 レビューの例: 0.0136 の雑音のあと小声 0.0029 が 300ms 続く
        let (clock, t0) = feed(&[0.0136, 0.0029, 0.0029, 0.0029]);
        assert_eq!(clock.quiet_at(t0 + MS(300)), Some(MS(0)));
    }

    #[test]
    fn 大きな声でも線は_electron_版より厳しくしない() {
        // 最大 0.0436 の 3 割は 0.013 だが、線は 0.01 で頭打ち
        let (clock, t0) = feed(&[0.0436, 0.011]);
        assert_eq!(clock.quiet_at(t0 + MS(100)), Some(MS(0)));
    }

    #[test]
    fn 小声だけの口述でも声を拾う() {
        // 2026-12-15 の小声の「はい」（最大 rms 0.0029）
        let (clock, t0) = feed(&[0.0012, 0.0029, 0.0010]);
        assert_eq!(clock.quiet_at(t0 + MS(200)), Some(MS(100)));
    }

    #[test]
    fn 下限に届かない音だけなら声は出ていない() {
        let (clock, t0) = feed(&[0.0015, 0.0008]);
        assert_eq!(clock.quiet_at(t0 + MS(100)), None);
    }

    #[test]
    fn まだ届いていない時間は無音に数えない() {
        let (clock, t0) = feed(&[0.03, 0.001]);
        // 最後に届いたのは t0+100ms。そこから 150ms 経っても、確かめた無音は 100ms のまま
        assert_eq!(clock.quiet_at(t0 + MS(250)), Some(MS(100)));
        // 届くのが 200ms を超えて遅れていたら縮めない
        assert_eq!(clock.quiet_at(t0 + MS(350)), None);
    }
}
