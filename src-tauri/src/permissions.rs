//! 許可の状態と要求（マイク・アクセシビリティ・オートメーション）
//!
//! cpal は TCC を見ず、未許可でもエラーにならずに無音が届く。ptt-listener も
//! 許可のダイアログを出さない（親が出す設計）。そこで起動時にここから続けて要求し、
//! 許可の作業が 1 回で済むようにする。
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
use std::ffi::c_void;
use std::sync::mpsc;
use std::time::Duration;

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
    static kAXTrustedCheckOptionPrompt: *const c_void;
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mic {
    Authorized,
    Denied,
    NotDetermined,
}

pub fn mic_status() -> Mic {
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else { return Mic::Denied };
    match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
        AVAuthorizationStatus::Authorized => Mic::Authorized,
        AVAuthorizationStatus::NotDetermined => Mic::NotDetermined,
        _ => Mic::Denied,
    }
}

/// マイクの許可を求める（未決定のときだけダイアログが出る）。答えを待って返す
pub fn request_mic() -> Mic {
    if mic_status() != Mic::NotDetermined {
        return mic_status();
    }
    let Some(audio) = (unsafe { AVMediaTypeAudio }) else { return Mic::Denied };
    let (tx, rx) = mpsc::channel();
    let block = block2::RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &block) };
    // ユーザーが答えるまで待つ（上限は長め。答えなければ未決定のまま）
    match rx.recv_timeout(Duration::from_secs(120)) {
        Ok(true) => Mic::Authorized,
        Ok(false) => Mic::Denied,
        Err(_) => mic_status(),
    }
}

/// アクセシビリティ。prompt が true なら、未許可のときにシステムの案内を出し、設定の一覧に載せる
pub fn accessibility_trusted(prompt: bool) -> bool {
    use core_foundation::base::TCFType;
    use core_foundation::boolean::CFBoolean;
    use core_foundation::dictionary::CFDictionary;
    use core_foundation::string::CFString;
    unsafe {
        let key = CFString::wrap_under_get_rule(kAXTrustedCheckOptionPrompt as _);
        let value = if prompt { CFBoolean::true_value() } else { CFBoolean::false_value() };
        let dict = CFDictionary::from_CFType_pairs(&[(key, value)]);
        AXIsProcessTrustedWithOptions(dict.as_concrete_TypeRef() as *const c_void)
    }
}

/// オートメーション（System Events）。osascript で貼り付ける経路のときだけ要る。
/// 最初の送出でダイアログが出るので、害のない問い合わせを 1 回送っておく
pub fn request_automation() -> bool {
    std::process::Command::new("/usr/bin/osascript")
        .env_remove("GEMINI_API_KEY") // PATH から探さない・キーを継がせない（レビュー C2）
        .args(["-e", "tell application \"System Events\" to get name of first process"])
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn IsSecureEventInputEnabled() -> u8;
}

/// いま Secure Input（パスワード入力中）か。キー監視（ptt-listener）の通知とは別に、OS に直接尋ねる。
/// トグル方式ではキー監視を起動しないので、通知だけに頼ると貼り付けを止められない（2026-12-15 レビュー）
pub fn secure_input() -> bool {
    unsafe { IsSecureEventInputEnabled() != 0 }
}
