//! 無音で捨てた口述が続いたら HUD で知らせる（2026-12-20）
//!
//! マイク本体のミュート（fifine のタッチミュート等）や許可の取り消しでは、ストリームは生きたまま
//! ゼロの音声が届き続ける。macOS 側のミュートにも出ないので、ログに「無音でした」と残るだけでは
//! 利用者は気づけない。1 回だけなら押し間違いもあるので、続いたときだけ知らせる。
use std::sync::Mutex;

/// この回数だけ続けて無音なら知らせる
pub const NOTIFY_AFTER: u32 = 2;

pub const MESSAGE: &str = "マイクから音が届いていません（マイク本体のミュートか、マイクの許可を確かめてください）";

/// 続けて無音だった回数を数える
#[derive(Default)]
pub struct SilenceWatch {
    streak: u32,
}

impl SilenceWatch {
    /// 無音で捨てた。知らせるべきなら true
    pub fn silent(&mut self) -> bool {
        self.streak = self.streak.saturating_add(1);
        self.streak >= NOTIFY_AFTER
    }

    /// 声が入った。数え直す
    pub fn heard(&mut self) {
        self.streak = 0;
    }

    pub fn streak(&self) -> u32 {
        self.streak
    }
}

/// アプリ全体で一つ（マイクは一つなので口述をまたいで数える）
static WATCH: Mutex<SilenceWatch> = Mutex::new(SilenceWatch { streak: 0 });

fn with<R>(f: impl FnOnce(&mut SilenceWatch) -> R) -> R {
    f(&mut WATCH.lock().unwrap_or_else(|e| e.into_inner()))
}

/// 無音で捨てた。知らせるべきなら続いた回数を返す
pub fn silent() -> Option<u32> {
    with(|w| w.silent().then(|| w.streak()))
}

/// 声が入った
pub fn heard() {
    with(SilenceWatch::heard);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 一回だけの無音では知らせない() {
        let mut w = SilenceWatch::default();
        assert!(!w.silent());
    }

    #[test]
    fn 二回続いたら知らせ以後も知らせる() {
        let mut w = SilenceWatch::default();
        assert!(!w.silent());
        assert!(w.silent());
        assert!(w.silent());
        assert_eq!(w.streak(), 3);
    }

    #[test]
    fn 声が入ったら数え直す() {
        let mut w = SilenceWatch::default();
        w.silent();
        w.heard();
        assert!(!w.silent());
    }
}
