//! トグル方式（押しっぱなしが使えないときの退路。electron/hotkey.ts を写したもの）
//!
//! グローバルショートカットを 1 回押すと録音を始め、もう 1 回で止める。アクセシビリティの許可は要らない
//! （macOS の RegisterEventHotKey）。押しっぱなしのキー監視（ptt.rs）が張れないとき
//! （アクセシビリティの許可が無い・作り直しを諦めた）に自動で切り替え、許可が下りてキー監視が
//! 張れたら外す。押した出来事はトレイ・履歴の窓のボタンと同じ道（[`crate::tray::toggle`]）で送る。
//!
//! 既定の候補は Electron 版と同じ順に登録を試す。Space の組み合わせは macOS がほぼ埋めていて、
//! Control+Option+Space は入力メニューの「次のソース」（id 61）と二重に発火する
//! （システム設定 > キーボード > キーボードショートカット > 入力ソース で外せる）。
//!
//! 環境変数（Electron 版と同じ名前）:
//!   VOICE_INPUT_HOTKEY_MODE  hold（既定）| toggle … toggle なら初めからキー監視を張らずにトグルにする
//!   VOICE_INPUT_HOTKEY       トグルのショートカット（例: Control+Option+V）
use crate::log;
use std::sync::Mutex;
use tauri::AppHandle;
use tauri_plugin_global_shortcut::{GlobalShortcutExt, ShortcutState};

const DEFAULT_ACCELERATORS: [&str; 3] = ["Control+Option+Space", "Control+Option+V", "Control+Option+D"];

/// 登録できたショートカット
static REGISTERED: Mutex<Option<String>> = Mutex::new(None);

/// 初めからトグル方式にするか
pub fn toggle_only() -> bool {
    match std::env::var("VOICE_INPUT_HOTKEY_MODE") {
        Ok(v) => match v.trim().to_lowercase().as_str() {
            "toggle" => true,
            "hold" | "" => false,
            other => {
                log!("Hotkey", "VOICE_INPUT_HOTKEY_MODE の値が不正です: {other}（hold か toggle）。押しっぱなしで続けます");
                false
            }
        },
        Err(_) => false,
    }
}

/// いまトグルが登録されているか
pub fn registered() -> bool {
    REGISTERED.lock().unwrap().is_some()
}

/// トグルを登録する。登録できたショートカット（できなければ None）。登録済みならそれを返す
pub fn enable(app: &AppHandle) -> Option<String> {
    let mut registered = REGISTERED.lock().unwrap();
    if registered.is_some() {
        return registered.clone();
    }
    let candidates: Vec<String> = match std::env::var("VOICE_INPUT_HOTKEY") {
        Ok(v) if !v.trim().is_empty() => vec![v.trim().to_string()],
        _ => DEFAULT_ACCELERATORS.iter().map(|s| s.to_string()).collect(),
    };
    for accelerator in candidates {
        let name = accelerator.clone();
        let result = app.global_shortcut().on_shortcut(accelerator.as_str(), move |app, _shortcut, event| {
            if event.state == ShortcutState::Pressed {
                log!("Hotkey", "{name} が押されました");
                crate::tray::toggle(app);
            }
        });
        match result {
            Ok(()) => {
                log!("Hotkey", "トグル方式: {accelerator} の監視を始めました");
                *registered = Some(accelerator);
                return registered.clone();
            }
            Err(e) => log!("Hotkey", "{accelerator} を登録できません: {e}"),
        }
    }
    log!("Hotkey", "ショートカットを登録できませんでした。トレイ・履歴の窓のボタンで操作してください");
    None
}

/// トグルを外す（キー監視が張れたとき）。
///
/// `unregister_all` は使わない。プラグインの内部の錠を持ったまま main thread の完了を待つので、
/// 同時に main thread でショートカットが押されると互いに待って止まる（tauri-plugin-global-shortcut
/// 2.4.1 の lib.rs。2026-12-15 の 2 者レビュー）。1 件ずつの `unregister` は錠を持たずに待つ
pub fn disable(app: &AppHandle) {
    let mut registered = REGISTERED.lock().unwrap();
    let Some(accelerator) = registered.clone() else { return };
    match app.global_shortcut().unregister(accelerator.as_str()) {
        Ok(()) => {
            *registered = None;
            log!("Hotkey", "押しっぱなしが使えるので、トグル（{accelerator}）を外しました");
        }
        Err(e) => log!("Hotkey", "{accelerator} を外せません: {e}"),
    }
}

/// 案内に出すショートカットの名前（記号で短く）
pub fn label(accelerator: &str) -> String {
    accelerator
        .split('+')
        .map(|k| match k {
            "Control" | "Ctrl" => "⌃",
            "Option" | "Alt" => "⌥",
            "Shift" => "⇧",
            "Command" | "Cmd" | "Super" => "⌘",
            other => other,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ショートカットを記号で短く出す() {
        assert_eq!(label("Control+Option+Space"), "⌃⌥Space");
        assert_eq!(label("Control+Option+V"), "⌃⌥V");
    }
}
